//! The arguments of `apkhaul search`.

use std::num::NonZeroU8;

use apkhaul_core::search::AppQuery;
use clap::builder::TypedValueParser;
use clap::{Args, value_parser};

use super::reason;
use crate::output::Failure;

#[derive(Args)]
pub struct FindArgs {
    /// Name of the app; several words need no quotes
    #[arg(required = true)]
    name: Vec<String>,

    /// Largest number of results, up to 250
    #[arg(
        long,
        value_name = "COUNT",
        default_value = "20",
        value_parser = value_parser!(u8).range(1..=250).try_map(NonZeroU8::try_from)
    )]
    limit: NonZeroU8,

    /// Language of the titles, such as de or pt-BR
    #[arg(long, default_value = "en")]
    locale: String,

    /// Country whose store is searched, such as DE
    #[arg(long, default_value = "US")]
    region: String,
}

impl FindArgs {
    pub fn query(&self) -> Result<AppQuery, Failure> {
        let query = AppQuery {
            name: self.name.join(" "),
            limit: self.limit,
            locale: self.locale.clone(),
            region: self.region.clone(),
        };
        match query.validate() {
            Ok(()) => Ok(query),
            Err(error) => Err(Failure::usage(reason(&error))),
        }
    }
}
