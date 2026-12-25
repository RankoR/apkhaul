use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Native ABI of a build, written the way Android names it (`arm64-v8a`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(into = "String", try_from = "String")]
pub enum Abi {
    /// 64-bit ARM.
    Arm64V8a,
    /// 32-bit ARMv7.
    ArmeabiV7a,
    /// 32-bit ARMv5, dropped in NDK r17.
    Armeabi,
    /// 32-bit x86.
    X86,
    /// 64-bit x86.
    X86_64,
    /// 32-bit MIPS, dropped in NDK r17.
    Mips,
    /// 64-bit MIPS, dropped in NDK r17.
    Mips64,
    /// 64-bit RISC-V.
    Riscv64,
    /// No native code, so the build runs on every ABI.
    Universal,
}

impl Abi {
    const ALL: [Self; 9] = [
        Self::Arm64V8a,
        Self::ArmeabiV7a,
        Self::Armeabi,
        Self::X86,
        Self::X86_64,
        Self::Mips,
        Self::Mips64,
        Self::Riscv64,
        Self::Universal,
    ];

    /// Android's name of the ABI, or `universal`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Arm64V8a => "arm64-v8a",
            Self::ArmeabiV7a => "armeabi-v7a",
            Self::Armeabi => "armeabi",
            Self::X86 => "x86",
            Self::X86_64 => "x86_64",
            Self::Mips => "mips",
            Self::Mips64 => "mips64",
            Self::Riscv64 => "riscv64",
            Self::Universal => "universal",
        }
    }
}

impl fmt::Display for Abi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Abi {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|abi| abi.as_str() == name)
            .ok_or_else(|| Error::Parse(format!("unknown ABI {name:?}")))
    }
}

impl TryFrom<String> for Abi {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        name.parse()
    }
}

impl From<Abi> for String {
    fn from(abi: Abi) -> Self {
        abi.as_str().to_owned()
    }
}
