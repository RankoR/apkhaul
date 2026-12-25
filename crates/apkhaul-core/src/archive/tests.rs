mod abis;
mod jar;
mod manifest;
mod package;
mod remote;
mod signature;
mod zip;

use std::io::Write;

use tempfile::NamedTempFile;

use super::file::{Archive, MAX_UNPACKED, Section};
use crate::Result;
use crate::tests::apk::{P256, SchemeSigner, V2, manifest, sign};
use crate::tests::zip::Zip;

fn file_with(content: &[u8]) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(content).unwrap();
    file
}

fn open(content: &[u8]) -> Result<Archive> {
    Archive::open(Section::open(file_with(content).path())?, &mut {
        MAX_UNPACKED
    })
}

/// An APK without native code.
fn app(split: Option<&str>) -> Zip {
    Zip::new()
        .deflated("AndroidManifest.xml", manifest(split))
        .stored("classes.dex", "code")
}

fn signed(zip: &Zip) -> Vec<u8> {
    sign(&zip.build(), &[(V2, vec![SchemeSigner::v2(&P256, 0x0201)])])
}
