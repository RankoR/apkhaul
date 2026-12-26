//! `apkhaul verify`

use std::path::Path;

use apkhaul_core::Error;
use apkhaul_core::archive::{PackageInfo, inspect_and_hash};
use apkhaul_core::model::Checksum;
use apkhaul_core::resolver::SignerPin;
use serde::Serialize;

use crate::output::{Failure, Text};

/// What is known about a file with a valid signature.
#[derive(Serialize)]
pub struct Verified {
    #[serde(flatten)]
    package: PackageInfo,
    sha256: Checksum,
}

/// Verifies a file, and who signed it if `signer` is given.
pub async fn verify(file: &Path, signer: Option<&SignerPin>) -> Result<Verified, Failure> {
    let result = inspect_and_hash(file).await;
    let result = result.and_then(|(package, sha256)| {
        signer.map_or(Ok(()), |signer| signer.check(&package))?;
        Ok(Verified { package, sha256 })
    });
    result.map_err(|error| {
        // Everything else is about what is in the file.
        let is_unreadable = matches!(error, Error::Io { .. });
        let failure = Failure::from(error);
        if is_unreadable {
            failure
        } else {
            failure.rejected()
        }
    })
}

impl Text for Verified {
    fn lines(&self) -> Vec<String> {
        let package = &self.package;
        let abis = Vec::from(package.abis.clone());
        let abis: Vec<_> = abis.iter().map(|abi| abi.as_str()).collect();
        let mut lines = vec![
            format!("package:      {}", package.package_id),
            format!(
                "version name: {}",
                package.version_name.as_deref().unwrap_or("-")
            ),
            format!("version code: {}", package.version_code),
        ];
        if let Some(split) = &package.split {
            lines.push(format!("split:        {split}"));
        }
        lines.push(format!("ABIs:         {}", abis.join(", ")));
        lines.extend(
            package
                .signers
                .iter()
                .map(|it| format!("signer:       {it}")),
        );
        lines.extend(
            package
                .past_signers
                .iter()
                .map(|it| format!("past signer:  {it}")),
        );
        lines.push(format!("file:         {}", self.sha256));
        lines
    }
}
