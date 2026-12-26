//! `apkhaul sources`

use apkhaul_core::config::{Config, GooglePlayConfig};
use apkhaul_core::model::{Checksum, TrustLevel};
use apkhaul_core::registry::{self, Exclusion, active_ids, all_ids, exclusion};
use apkhaul_core::store::StoreCapabilities;
use apkhaul_core::stores::fdroid::Repository;
use apkhaul_core::stores::google_play::GooglePlay;
use serde::Serialize;

use super::table;
use crate::output::{Failure, Text};

/// All stores, those that are asked first and in this order.
#[derive(Serialize)]
pub struct Sources {
    sources: Vec<Source>,
}

#[derive(Serialize)]
struct Source {
    id: String,
    /// Whether it is asked unless `--sources` names others.
    active: bool,
    /// Whether a download accepts its files without `--min-trust` or `--allow-untrusted`.
    trusted_by_default: bool,
    capabilities: StoreCapabilities,
    /// Why it isn't in the default order.
    exclusion: Option<Exclusion>,
    /// Whether it has a token that is useless without the email of its account.
    #[serde(skip)]
    needs_email: bool,
    /// Where it is, if it is an F-Droid repository.
    repository: Option<RepositoryInfo>,
}

/// An F-Droid repository, with the servers instead of the addresses, which can have credentials.
#[derive(Serialize)]
struct RepositoryInfo {
    server: String,
    mirrors: Vec<String>,
    /// Certificate that signs the index.
    fingerprint: Checksum,
}

impl From<&Repository> for RepositoryInfo {
    fn from(repository: &Repository) -> Self {
        let (address, mirrors) = repository.addresses();
        Self {
            server: address.to_string(),
            mirrors: mirrors.iter().map(ToString::to_string).collect(),
            fingerprint: repository.fingerprint(),
        }
    }
}

pub fn sources(config: &Config) -> Result<Sources, Failure> {
    let mut ids = active_ids(config);
    let active = ids.len();
    let others = all_ids(config).into_iter();
    ids.extend(others.filter(|id| !ids.contains(id)).collect::<Vec<_>>());
    let repositories = Repository::all(config)?;
    let opened = registry::open(config, &ids, None)?;
    let sources = opened.iter().enumerate().map(|(place, source)| {
        let store = source.store();
        let capabilities = store.capabilities();
        let mut repositories = repositories.iter();
        Source {
            id: store.id().to_owned(),
            active: place < active,
            trusted_by_default: capabilities.max_trust_level >= TrustLevel::DEFAULT_MINIMUM,
            capabilities,
            exclusion: exclusion(config, store.id()),
            needs_email: store.id() == GooglePlay::ID && needs_email(&config.google_play),
            repository: repositories
                .find(|it| it.id() == store.id())
                .map(Into::into),
        }
    });
    Ok(Sources {
        sources: sources.collect(),
    })
}

fn needs_email(config: &GooglePlayConfig) -> bool {
    config.aas_token.is_some() && config.email.as_ref().is_none_or(String::is_empty)
}

impl Text for Sources {
    fn lines(&self) -> Vec<String> {
        let rows = self.sources.iter().map(|source| {
            let can = &source.capabilities;
            let abilities = [
                (can.list_versions, "versions"),
                (can.version_name, "@NAME"),
                (can.version_code, "@code:N"),
            ];
            let abilities = abilities.into_iter().filter(|(can, _)| *can);
            let abilities: Vec<_> = abilities.map(|(_, what)| what).collect();
            let repository = source.repository.as_ref();
            [
                source.id.clone(),
                can.max_trust_level.to_string(),
                source.state(),
                abilities.join(", "),
                repository.map_or_else(String::new, |it| it.server.clone()),
            ]
        });
        let header = ["STORE", "TRUST LEVEL", "DOWNLOADS", "CAN", "SERVER"].map(str::to_owned);
        table([header].into_iter().chain(rows).collect())
    }
}

impl Source {
    /// Whether a download uses it, for people.
    fn state(&self) -> String {
        let option = if self.trusted_by_default {
            ""
        } else {
            " with --allow-untrusted"
        };
        match (self.active, self.exclusion) {
            // Also if the configuration names it, because a download would end there.
            (_, Some(Exclusion::NoAccount)) => {
                "no: needs an account, see `apkhaul auth`".to_owned()
            }
            (true, _) if self.needs_email => "no: its AAS token needs an email".to_owned(),
            (true, _) if self.trusted_by_default => "yes".to_owned(),
            (true, _) => format!("only{option}"),
            (false, Some(Exclusion::TermsOfUse)) => {
                format!("only if named{option}: its terms forbid programs like this")
            }
            (false, Some(Exclusion::OtherSigner)) => {
                format!("only if named{option}: signs apps of others with its own key")
            }
            (false, None) => "no: not in the configured sources".to_owned(),
        }
    }
}
