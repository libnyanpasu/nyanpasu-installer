//! Pure Rust PE resource rewriting, before the final payload offset is assigned.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use editpe::{
    Image, VersionInfo, VersionStringTable,
    types::{VersionU16, VersionU32},
};
use snafu::{ResultExt, Snafu};

use crate::config::TauriConfig;

/// Contextual failures from PE and ICO resource editing.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("cannot parse stub PE: {source}"))]
    ParsePe { source: editpe::ImageReadError },
    #[snafu(display("cannot read icon {path:?}: {source}"))]
    ReadIcon { path: PathBuf, source: io::Error },
    #[snafu(display("cannot replace PE icon group: {source}"))]
    ReplaceIcon { source: editpe::ResourceError },
    #[snafu(display("cannot read PE version info: {source}"))]
    ReadVersion { source: editpe::ResourceError },
    #[snafu(display("invalid version {version}: {source}"))]
    ParseVersion {
        version: String,
        source: semver::Error,
    },
    #[snafu(display("version component exceeds Windows' 16-bit limit: {version}"))]
    VersionRange { version: String },
    #[snafu(display("cannot replace PE version info: {source}"))]
    ReplaceVersion { source: editpe::ResourceError },
    #[snafu(display("cannot rebuild PE resource directory: {source}"))]
    WriteResources { source: editpe::ImageWriteError },
}

/// Replace the main icon and every existing version language table. Preserve
/// unrelated resources, including the stub's application manifest.
pub fn rewrite(bytes: &[u8], config: &TauriConfig, icon: &Path) -> Result<Vec<u8>, Error> {
    let mut image = Image::parse(bytes).context(ParsePeSnafu)?;
    let icon = fs::read(icon).context(ReadIconSnafu { path: icon })?;
    let mut resources = image.resource_directory().cloned().unwrap_or_default();
    resources
        .set_main_icon(icon.as_slice())
        .context(ReplaceIconSnafu)?;
    let mut version = resources
        .get_version_info()
        .context(ReadVersionSnafu)?
        .unwrap_or_else(VersionInfo::default);
    let parsed = semver::Version::parse(&config.version).context(ParseVersionSnafu {
        version: &config.version,
    })?;
    if [parsed.major, parsed.minor, parsed.patch]
        .iter()
        .any(|&v| v > u16::MAX as u64)
    {
        return Err(Error::VersionRange {
            version: config.version.clone(),
        });
    }
    // Windows numeric fields cannot represent prereleases; retain the complete
    // semver string in the string tables and payload manifest.
    let numeric = VersionU32 {
        major: ((parsed.major as u32) << 16) | parsed.minor as u32,
        minor: (parsed.patch as u32) << 16,
    };
    version.info.file_version = numeric;
    version.info.product_version = numeric;
    if version.strings.is_empty() {
        version.strings.push(VersionStringTable {
            key: "040904b0".into(),
            ..Default::default()
        });
        version.vars = vec![VersionU16 {
            major: 0x0409,
            minor: 0x04b0,
        }];
    }
    for table in &mut version.strings {
        for (key, value) in [
            ("ProductName", config.product_name.as_str()),
            ("CompanyName", config.manufacturer()),
            ("FileVersion", config.version.as_str()),
            ("ProductVersion", config.version.as_str()),
            (
                "FileDescription",
                config
                    .bundle
                    .short_description
                    .as_deref()
                    .unwrap_or(&config.product_name),
            ),
            (
                "LegalCopyright",
                config.bundle.copyright.as_deref().unwrap_or(""),
            ),
        ] {
            table.strings.insert(key.into(), value.into());
        }
    }
    resources
        .set_version_info(&version)
        .context(ReplaceVersionSnafu)?;
    image
        .set_resource_directory(resources)
        .context(WriteResourcesSnafu)?;
    Ok(image.data().to_vec())
}
