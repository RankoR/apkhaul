//! Finds apps by their names, because everything else needs a package ID.
//!
//! Nothing here chooses an app. The first result is often another one than the one that was meant, and
//! only somebody who knows what was meant can tell.

#[cfg(test)]
mod tests;

use std::num::NonZeroU8;

use playhound::{AppOverview, Client, Locale, PriceFilter, SearchQuery};
use serde::Serialize;

use crate::config::Config;
use crate::http::{Retries, RetryPolicy};
use crate::model::{PackageId, ResolveQuery, normalized_locale};
use crate::play_website::{RETRY, client, failure};
use crate::text::cleaned;
use crate::{Error, Result};

/// What to look for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppQuery {
    /// Name of the app, or other words that describe it.
    pub name: String,
    /// How many results to return at most. Google Play has no more than about 250 for a name.
    pub limit: NonZeroU8,
    /// Language of the results, such as `en` or `en-US`. Google Play takes English for one that it doesn't
    /// have.
    pub locale: String,
    /// Country whose store is searched, such as `US`.
    pub region: String,
}

impl AppQuery {
    /// Checks the query without asking Google Play.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if the name is empty, or if the locale or the region is malformed.
    pub fn validate(&self) -> Result<()> {
        self.request().map(|_| ())
    }

    fn request(&self) -> Result<SearchQuery> {
        if self.name.trim().is_empty() {
            return Err(Error::Parse("the name of the app is empty".into()));
        }
        let place = ResolveQuery {
            locale: Some(self.locale.clone()),
            region: Some(self.region.clone()),
            ..ResolveQuery::default()
        };
        place.validate()?;
        let language = normalized_locale(&self.locale).unwrap_or_default();
        let locale = Locale::new(language.replace('_', "-"), &self.region)
            .map_err(|error| Error::Parse(error.to_string()))?;
        Ok(SearchQuery::new(&self.name)
            .limit(self.limit.get().into())
            .price(PriceFilter::Free)
            .locale(locale))
    }
}

/// An app that Google Play has found.
///
/// The developer has chosen the texts. They have no characters that could drive a terminal, start a line,
/// or be invisible, and no two blanks in a row. What they say can still be wrong.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct FoundApp {
    /// Package ID, for a download.
    pub package_id: PackageId,
    /// Title in the requested language, if the developer has translated it.
    pub title: String,
    /// Name of the developer, if Google Play shows one.
    pub developer: Option<String>,
    /// The app was installed at least this many times. Google Play shows only round numbers. `None` if it
    /// shows none that can be read.
    pub installs: Option<u64>,
}

/// Searches Google Play with the requests of its website, without an account.
///
/// The requests have the proxy and the
/// [interval](crate::config::StoreConfig::min_request_interval_ms) of the store `google-play`, but not the
/// configured user agent. Each one may take as long as the two shared timeouts together.
#[derive(Debug)]
pub struct GooglePlaySearch {
    client: Client,
    retry: RetryPolicy,
}

impl GooglePlaySearch {
    /// Sets up the client without a request.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidConfig`] if the options for the network can't be applied.
    pub fn new(config: &Config) -> Result<Self> {
        Self::build(config, RETRY)
    }

    fn build(config: &Config, retry: RetryPolicy) -> Result<Self> {
        let client = client(config)?;
        Ok(Self { client, retry })
    }

    /// Finds free apps, in the order of Google Play. Paid ones are left out, even if the query is exactly
    /// the name of one.
    ///
    /// # Errors
    ///
    /// [`Error::Parse`] if the query is malformed or the answer can't be read, [`Error::RateLimited`] if
    /// Google refuses more requests for now, [`Error::BlockedByAntiBot`] if it wants a CAPTCHA to be
    /// solved, and [`Error::Http`] if a request failed. No result isn't an error.
    pub async fn search(&self, query: &AppQuery) -> Result<Vec<FoundApp>> {
        self.search_with(query, |request| self.client.search(request))
            .await
    }

    /// Searches with `ask`, which sends the requests.
    async fn search_with<F>(
        &self,
        query: &AppQuery,
        ask: impl Fn(SearchQuery) -> F + Send,
    ) -> Result<Vec<FoundApp>>
    where
        F: Future<Output = playhound::Result<Vec<AppOverview>>> + Send,
    {
        let request = query.request()?;
        let mut retries = Retries::new(self.retry);
        let apps = loop {
            match ask(request.clone()).await {
                Ok(apps) => break apps,
                Err(error) => retries.wait_after(failure(error)).await?,
            }
        };
        // Google was asked only for free apps, so one without a price that can be read is free too.
        let free = apps.iter().filter(|app| app.is_free != Some(false));
        free.map(found).collect()
    }
}

fn found(app: &AppOverview) -> Result<FoundApp> {
    let developer = app.developer.as_deref().map(cleaned);
    Ok(FoundApp {
        package_id: PackageId::new(app.app_id.as_str())?,
        title: cleaned(&app.title),
        developer: developer.filter(|name| !name.is_empty()),
        installs: app.installs_text.as_deref().and_then(count),
    })
}

/// The zeros of the digits that languages of Google Play have. The other nine follow each of them.
const ZEROS: [char; 17] = [
    '0', '\u{660}', '\u{6f0}', '\u{966}', '\u{9e6}', '\u{a66}', '\u{ae6}', '\u{b66}', '\u{be6}',
    '\u{c66}', '\u{ce6}', '\u{d66}', '\u{e50}', '\u{ed0}', '\u{1040}', '\u{17e0}', '\u{1810}',
];

/// Reads a number such as `10,000+`, `10.000+`, or `+۱۰٬۰۰۰`. One with a word, such as `10 thousand`, has
/// another meaning than its digits, so it isn't read.
fn count(text: &str) -> Option<u64> {
    let mut count = None;
    for char in text.chars().filter(|char| char.is_alphanumeric()) {
        let digit = ZEROS.iter().find_map(|zero| {
            u32::from(char)
                .checked_sub(u32::from(*zero))
                .filter(|it| *it < 10)
        })?;
        count = Some(
            count
                .unwrap_or(0_u64)
                .checked_mul(10)?
                .checked_add(digit.into())?,
        );
    }
    count
}
