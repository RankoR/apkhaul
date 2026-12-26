//! The local list of signers.

use apkhaul_core::config::default_data_dir;
use apkhaul_core::signers::SignerList;

use crate::output::Failure;

/// Loads the local list, if there is one.
pub async fn local_list() -> Result<Option<SignerList>, Failure> {
    let Some(dir) = default_data_dir() else {
        return Ok(None);
    };
    Ok(SignerList::open(&dir).await?)
}
