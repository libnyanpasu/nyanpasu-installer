//! Derive v14 requirements from every installed PE, including resource DLLs.
use nyanpasu_installer_format::vc_runtime::{Architecture, VcRuntimeRequirement, Version};
use object::read::pe::{ImageNtHeaders, ImageOptionalHeader, PeFile};
use serde::Deserialize;
use std::{fs, io, path::PathBuf};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub minimum: Option<Version>,
    #[serde(default)]
    pub skip: bool,
}

#[derive(Debug, snafu::Snafu)]
pub enum Error {
    #[snafu(display("cannot read PE {path:?}: {source}"))]
    Read { path: PathBuf, source: io::Error },
    #[snafu(display("cannot inspect PE {path:?}: {source}"))]
    Inspect {
        path: PathBuf,
        source: object::Error,
    },
    #[snafu(display("VC runtime override {minimum} lowers detected requirement {detected}"))]
    LowerMinimum { minimum: Version, detected: Version },
    #[snafu(display("VC runtime minimum must be v14, got {minimum}"))]
    InvalidMinimum { minimum: Version },
}

fn imports_v14(name: &[u8]) -> bool {
    let name = name.to_ascii_lowercase();
    (name.starts_with(b"vcruntime140") || name.starts_with(b"msvcp140")) && name.ends_with(b".dll")
        || name == b"concrt140.dll"
        || name == b"vcomp140.dll"
}

fn inspect<Pe: ImageNtHeaders>(file: PeFile<'_, Pe>) -> object::Result<Option<Version>> {
    if let Some(table) = file.import_table()? {
        let mut descriptors = table.descriptors()?;
        while let Some(descriptor) = descriptors.next()? {
            if imports_v14(table.name(descriptor.name.get(object::LittleEndian))?) {
                return Ok(Some(Version([
                    14,
                    file.nt_headers()
                        .optional_header()
                        .minor_linker_version()
                        .into(),
                    0,
                    0,
                ])));
            }
        }
    }
    Ok(None)
}

/// Non-PE resources do not contribute; malformed PE inputs fail packaging.
pub fn inspect_pe(bytes: &[u8]) -> object::Result<Option<Version>> {
    if !bytes.starts_with(b"MZ") {
        return Ok(None);
    }
    match object::FileKind::parse(bytes)? {
        object::FileKind::Pe32 => inspect(object::read::pe::PeFile32::parse(bytes)?),
        object::FileKind::Pe64 => inspect(object::read::pe::PeFile64::parse(bytes)?),
        _ => Ok(None),
    }
}

pub fn derive(
    paths: impl IntoIterator<Item = PathBuf>,
    architecture: Architecture,
    options: &Options,
) -> Result<Option<VcRuntimeRequirement>, Error> {
    if options.skip {
        return Ok(None);
    }
    let mut detected = None;
    for path in paths {
        let bytes = fs::read(&path).map_err(|source| Error::Read {
            path: path.clone(),
            source,
        })?;
        detected =
            detected.max(inspect_pe(&bytes).map_err(|source| Error::Inspect { path, source })?);
    }
    apply_override(detected, architecture, options)
}

pub fn apply_override(
    detected: Option<Version>,
    architecture: Architecture,
    options: &Options,
) -> Result<Option<VcRuntimeRequirement>, Error> {
    if options.skip {
        return Ok(None);
    }
    if let Some(minimum) = options.minimum {
        if minimum.0[0] != 14 {
            return Err(Error::InvalidMinimum { minimum });
        }
        if let Some(detected) = detected
            && minimum < detected
        {
            return Err(Error::LowerMinimum { minimum, detected });
        }
    }
    // An override raises an observed dependency; it does not invent one.
    Ok(detected.map(|minimum| VcRuntimeRequirement {
        minimum: options.minimum.unwrap_or(minimum),
        architecture,
    }))
}
