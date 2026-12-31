//! Visual C++ runtime metadata, independent of product semantic versions.
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

/// Windows four-component version; ordering compares numeric components.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(pub [u16; 4]);

#[derive(Debug, snafu::Snafu)]
#[snafu(display("invalid runtime version {value:?}; expected major.minor[.build[.revision]]"))]
pub struct ParseVersionError {
    pub value: String,
}

impl FromStr for Version {
    type Err = ParseVersionError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let parts: Vec<_> = value.split('.').collect();
        let invalid = || ParseVersionError {
            value: value.into(),
        };
        if !(2..=4).contains(&parts.len()) {
            return Err(invalid());
        }
        let mut version = [0; 4];
        for (out, part) in version.iter_mut().zip(parts) {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            *out = part.parse().map_err(|_| invalid())?;
        }
        Ok(Self(version))
    }
}
impl TryFrom<String> for Version {
    type Error = ParseVersionError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d] = self.0;
        write!(f, "{a}.{b}.{c}.{d}")
    }
}
impl From<Version> for String {
    fn from(value: Version) -> Self {
        value.to_string()
    }
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::EnumIter,
    strum::VariantArray,
    strum::FromRepr,
)]
#[serde(rename_all = "lowercase")]
#[derive(strum::IntoStaticStr, strum::EnumProperty)]
#[strum(serialize_all = "lowercase")]
#[repr(u8)]
pub enum Architecture {
    #[strum(props(url = "https://aka.ms/vc14/vc_redist.x64.exe"))]
    X64 = 0,
    #[strum(props(url = "https://aka.ms/vc14/vc_redist.arm64.exe"))]
    Arm64 = 1,
}
impl Architecture {
    pub fn label(self) -> &'static str {
        self.into()
    }
    /// Microsoft Learn's permanent latest-supported-v14 links (verified 2026-10-24).
    pub fn download_url(self) -> &'static str {
        strum::EnumProperty::get_str(&self, "url").expect("VC download URL")
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcRuntimeRequirement {
    pub minimum: Version,
    pub architecture: Architecture,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::EnumIter,
    strum::VariantArray,
    strum::FromRepr,
)]
#[repr(u8)]
pub enum VcRedistMode {
    Embed = 0,
    Download = 1,
}
