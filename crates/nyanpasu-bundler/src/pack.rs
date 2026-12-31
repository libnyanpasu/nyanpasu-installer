//! Validated inputs, private staging, signing, compression, and final artifacts.

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    str::FromStr,
};

use clap::Args;
use nyanpasu_installer_format::{
    Entry, EntryKind, InstallManifest, Placeholder, WebView2Mode, payload,
    placeholder::FORMAT_VERSION, uninstaller, write_payload,
};
use sha2::{Digest, Sha256};
use snafu::{ResultExt, Snafu};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    collect::{self, SourceFile},
    config, marker, resources,
    sign::{self, Role, SignCommand},
};

/// Runtime variant selected by `--webview2`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebView2Source {
    None,
    /// CI supplies a bootstrapper; packaging never downloads it.
    Embed,
    /// The installer downloads it at runtime.
    Download,
    /// Explicit directory, or the fixed-runtime path from the merged config.
    Fixed(Option<PathBuf>),
}

impl FromStr for WebView2Source {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (name, dir) = value
            .split_once('=')
            .map_or((value, None), |(name, dir)| (name, Some(dir)));
        match (name.parse::<WebView2Mode>(), dir) {
            (Ok(WebView2Mode::None), None) => Ok(Self::None),
            (Ok(WebView2Mode::Embed), None) => Ok(Self::Embed),
            (Ok(WebView2Mode::Download), None) => Ok(Self::Download),
            (Ok(WebView2Mode::Fixed), dir) if dir != Some("") => {
                Ok(Self::Fixed(dir.map(PathBuf::from)))
            }
            _ => Err(Error::ValidateWebView2 {
                value: value.into(),
            }),
        }
    }
}
impl WebView2Source {
    fn mode(&self) -> WebView2Mode {
        match self {
            Self::None => WebView2Mode::None,
            Self::Embed => WebView2Mode::Embed,
            Self::Download => WebView2Mode::Download,
            Self::Fixed(_) => WebView2Mode::Fixed,
        }
    }
}
impl fmt::Display for WebView2Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.mode().into())?;
        if let Self::Fixed(Some(dir)) = self {
            write!(f, "={}", dir.display())?
        }
        Ok(())
    }
}

/// The §7.1 `pack` command's complete argument set.
#[derive(Clone, Debug, Args)]
pub struct PackArgs {
    /// Base Tauri JSON config.
    #[arg(long = "from-tauri", visible_alias = "tauri-config")]
    pub tauri_config: Option<PathBuf>,
    /// Ordered RFC 7386 JSON merge patches.
    #[arg(short = 'c',requires="tauri_config", action = clap::ArgAction::Append)]
    pub config: Vec<PathBuf>,
    /// Product-specific plugin options.
    #[arg(long)]
    pub installer_config: PathBuf,
    /// x86_64-pc-windows-msvc or aarch64-pc-windows-msvc.
    #[arg(long)]
    pub target: String,
    /// Prebuilt main executable directory.
    #[arg(long)]
    pub app_dir: PathBuf,
    /// Precompiled bare installer stub.
    #[arg(long)]
    pub stub: PathBuf,
    /// Runtime variant: none, embed, download, fixed or fixed=<directory>.
    #[arg(long, default_value = "embed")]
    pub webview2: WebView2Source,
    /// Pre-downloaded bootstrapper, required for embed only.
    #[arg(long)]
    pub webview2_bootstrapper: Option<PathBuf>,
    /// Where a detected VC++ dependency comes from: download at install time, or
    /// embed (vc_redist.<arch>.exe in app-dir) or embed=<exe> for offline fixed builds.
    #[arg(long, default_value = "auto")]
    pub vc_redist: VcRedistSource,
    /// Artifact directory (download artifacts use its nsis-updater subdirectory).
    #[arg(long)]
    pub out: PathBuf,
    /// Executable-signing argument template, run without a shell: once per file
    /// with {file} (and optionally {role}: app, sidecar, resource, uninstaller or
    /// setup, also in NYANPASU_SIGN_ROLE), or once per round with {list}, a file
    /// of `role<TAB>path` lines. Rounds: what we build of the installed files (the
    /// app, the uninstaller and installer.toml's [signing] files), then the setup.
    #[arg(long)]
    pub sign_command: Option<String>,
    /// Wrap the completed setup executable in a v1-compatible .nsis.zip.
    #[arg(long)]
    pub updater_zip: bool,
}

/// Completed artifacts and the exact payload metadata.
#[derive(Debug)]
pub struct PackOutput {
    /// Final setup path.
    pub setup: PathBuf,
    /// Optional v1-compatible archive; this is not updater-signed by the bundler.
    pub updater_zip: Option<PathBuf>,
    /// Manifest embedded in setup.
    pub manifest: InstallManifest,
}

/// Each packaging failure identifies its stage and relevant path/value.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("expected auto, download, embed or embed=<exe>, got {value:?}"))]
    ValidateVcRedist { value: String },
    #[snafu(display("cannot derive VC++ requirement: {source}"))]
    DeriveVcRuntime { source: crate::vc_runtime::Error },
    #[snafu(display("expected none, embed, download, fixed or fixed=<dir>, got {value:?}"))]
    ValidateWebView2 { value: String },
    #[snafu(display("cannot load packaging configuration: {source}"))]
    LoadConfig { source: config::Error },
    #[snafu(display("unsupported Windows target {target}"))]
    ValidateTarget { target: String },
    #[snafu(display("embed requires --webview2-bootstrapper, and other modes must omit it"))]
    ValidateBootstrapper,
    #[snafu(display("cannot collect application inputs: {source}"))]
    CollectInputs { source: collect::Error },
    #[snafu(display("cannot read file {path:?}: {source}"))]
    ReadFile { path: PathBuf, source: io::Error },
    #[snafu(display("cannot write file {path:?}: {source}"))]
    WriteFile { path: PathBuf, source: io::Error },
    #[snafu(display("cannot create directory {path:?}: {source}"))]
    CreateDirectory { path: PathBuf, source: io::Error },
    #[snafu(display("cannot resolve directory {path:?}: {source}"))]
    ResolvePath { path: PathBuf, source: io::Error },
    #[snafu(display("cannot create private staging directory: {source}"))]
    CreateStaging { source: io::Error },
    #[snafu(display("invalid stub locator: {source}"))]
    ReadLocator {
        source: nyanpasu_installer_format::placeholder::Error,
    },
    #[snafu(display("invalid [signing] pattern {pattern:?}: {source}"))]
    ParseSigningPattern {
        pattern: String,
        source: glob::PatternError,
    },
    #[snafu(display("[signing] pattern {pattern:?} matches no installed file"))]
    SelectSigned { pattern: String },
    #[snafu(display("cannot inspect {path:?} before signing it: {source}"))]
    InspectSigned {
        path: PathBuf,
        source: object::Error,
    },
    #[snafu(display(
        "{file} already carries a signature, a vendor's for a file we do not build; remove it from [signing] so it keeps that signature"
    ))]
    ReplaceSignature { file: String },
    #[snafu(display("cannot prepare the signed uninstaller as the setup's head: {source}"))]
    PrepareUninstaller {
        source: nyanpasu_installer_format::uninstaller::Error,
    },
    #[snafu(display("input stub already contains a payload: {path:?}"))]
    ValidateBareStub { path: PathBuf },
    #[snafu(display("cannot parse stub PE {path:?}: {source}"))]
    ParseStub {
        path: PathBuf,
        source: editpe::ImageReadError,
    },
    #[snafu(display("stub machine {machine:#x} does not match target {target}"))]
    ValidateStubTarget { machine: u16, target: String },
    #[snafu(display("cannot patch main binary {path:?}: {source}"))]
    PatchMain {
        path: PathBuf,
        source: marker::Error,
    },
    #[snafu(display("cannot copy {from:?} to {to:?}: {source}"))]
    CopyFile {
        from: PathBuf,
        to: PathBuf,
        source: io::Error,
    },
    #[snafu(display("cannot parse signing command: {source}"))]
    ParseSigner { source: sign::Error },
    #[snafu(display("cannot sign executable: {source}"))]
    SignExecutable { source: sign::Error },
    #[snafu(display("cannot build payload: {source}"))]
    BuildPayload { source: payload::Error },
    #[snafu(display("cannot rewrite setup PE resources: {source}"))]
    RewriteResources { source: resources::Error },
    #[snafu(display("cannot create updater archive {path:?}: {source}"))]
    CreateZip {
        path: PathBuf,
        source: zip::result::ZipError,
    },
    #[snafu(display("cannot publish artifact {path:?}: {source}"))]
    PublishArtifact { path: PathBuf, source: io::Error },
}

/// Architecture label used by the established artifact filename convention.
pub fn architecture(target: &str) -> Result<&'static str, Error> {
    match target {
        "x86_64-pc-windows-msvc" => Ok("x64"),
        "aarch64-pc-windows-msvc" => Ok("arm64"),
        _ => Err(Error::ValidateTarget {
            target: target.to_owned(),
        }),
    }
}

/// Config-derived setup filename, retaining Tauri's existing publication layout.
pub fn output_name(product: &str, version: &str, target: &str) -> Result<String, Error> {
    Ok(format!(
        "{product}_{version}_{}-setup.exe",
        architecture(target)?
    ))
}

fn copy(from: &Path, to: &Path) -> Result<(), Error> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).context(CreateDirectorySnafu { path: parent })?;
    }
    fs::copy(from, to).context(CopyFileSnafu { from, to })?;
    Ok(())
}

fn digest(path: &Path, destination: &str, kind: EntryKind) -> Result<Entry, Error> {
    let mut file = File::open(path).context(ReadFileSnafu { path })?;
    let mut hash = Sha256::new();
    let mut len = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).context(ReadFileSnafu { path })?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        len += count as u64;
    }
    Ok(Entry {
        path: destination.to_owned(),
        len,
        sha256: hash.finalize().into(),
        kind,
    })
}

/// Pack an app without modifying any input and without network access. Only a
/// configured signing command is executed; app, stub and sidecars are never run.
pub fn pack(args: &PackArgs) -> Result<PackOutput, Error> {
    let config = if let Some(path) = &args.tauri_config {
        config::PackageManifest::from(
            &config::load_tauri(path, &args.config).context(LoadConfigSnafu)?,
        )
    } else {
        config::load_package(&args.installer_config).context(LoadConfigSnafu)?
    };
    let source = args.tauri_config.as_ref().unwrap_or(&args.installer_config);
    let installer = config::load_installer(&args.installer_config).context(LoadConfigSnafu)?;
    let filename = output_name(&config.product_name, &config.version, &args.target)?;
    let config_path = std::path::absolute(source).context(ResolvePathSnafu { path: source })?;
    let config_dir = config_path.parent().unwrap();
    if (args.webview2 == WebView2Source::Embed) != args.webview2_bootstrapper.is_some() {
        return Err(Error::ValidateBootstrapper);
    }
    let fixed = match &args.webview2 {
        WebView2Source::Fixed(Some(path)) => Some(path.clone()),
        WebView2Source::Fixed(None) => Some(
            config_dir.join(
                config
                    .fixed_runtime
                    .as_deref()
                    .unwrap_or(Path::new("WebView2")),
            ),
        ),
        _ => None,
    };
    let files = collect::collect(
        &config,
        config_dir,
        &args.app_dir,
        &args.target,
        fixed.as_deref(),
        args.webview2_bootstrapper.as_deref(),
    )
    .context(CollectInputsSnafu)?;
    let stub = fs::read(&args.stub).context(ReadFileSnafu { path: &args.stub })?;
    if Placeholder::read(&stub)
        .context(ReadLocatorSnafu)?
        .payload_len
        != 0
    {
        return Err(Error::ValidateBareStub {
            path: args.stub.clone(),
        });
    }
    let image =
        editpe::Image::parse(stub.as_slice()).context(ParseStubSnafu { path: &args.stub })?;
    let machine = image.coff_header().machine;
    let expected = if args.target == "x86_64-pc-windows-msvc" {
        0x8664
    } else {
        0xaa64
    };
    if machine != expected {
        return Err(Error::ValidateStubTarget {
            machine,
            target: args.target.clone(),
        });
    }
    let icon = config_dir.join(&config.icon);
    // Rewritten once, before any user-supplied signer runs. The bare stub with
    // product resources is both the uninstaller and the base of the setup.
    let branded = resources::rewrite(&stub, &config, &icon).context(RewriteResourcesSnafu)?;
    let signer = args
        .sign_command
        .as_deref()
        .map(SignCommand::parse)
        .transpose()
        .context(ParseSignerSnafu)?;
    let sign = |files: &[(PathBuf, Role)]| -> Result<(), Error> {
        if let Some(signer) = &signer {
            signer.run(files).context(SignExecutableSnafu)?;
        }
        Ok(())
    };

    let out = if args.webview2 == WebView2Source::Download {
        args.out.join("nsis-updater")
    } else {
        args.out.clone()
    };
    fs::create_dir_all(&out).context(CreateDirectorySnafu { path: &out })?;
    let out = std::path::absolute(&out).context(ResolvePathSnafu { path: &out })?;
    let staging = tempfile::tempdir_in(&out).context(CreateStagingSnafu)?;
    let content = staging.path().join("files");
    for SourceFile {
        source,
        destination,
        ..
    } in &files
    {
        copy(source, &content.join(destination))?;
    }

    let main = content.join(config.executable.clone());
    if args.tauri_config.is_some() {
        let mut main_bytes = fs::read(&main).context(ReadFileSnafu { path: &main })?;
        marker::patch_bundle_type(&mut main_bytes).context(PatchMainSnafu { path: &main })?;
        fs::write(&main, main_bytes).context(WriteFileSnafu { path: &main })?;
    }
    // The first round: what we build of the installed files. The uninstaller is
    // then carried as the setup's head, which the installer writes back out as
    // uninstall.exe, so the payload holds no second copy.
    let signing = config::load_signing(&args.installer_config).context(LoadConfigSnafu)?;
    let mut round = signed_files(
        &signing,
        &files,
        &config.executable,
        &content,
        &config,
        &args.target,
        config_dir,
    )?;
    round.push((main.clone(), Role::App));
    let uninstall = content.join(uninstaller::PATH);
    fs::write(&uninstall, &branded).context(WriteFileSnafu { path: &uninstall })?;
    round.push((uninstall.clone(), Role::Uninstaller));
    sign(&round)?;
    let signed = fs::read(&uninstall).context(ReadFileSnafu { path: &uninstall })?;
    let (head, uninstaller) = uninstaller::head(&signed).context(PrepareUninstallerSnafu)?;
    let mut entries = Vec::with_capacity(files.len());
    for file in &files {
        entries.push(digest(
            &content.join(&file.destination),
            &file.destination,
            file.kind,
        )?);
    }
    use nyanpasu_installer_format::vc_runtime::{Architecture, VcRedistMode};
    let options = config::load_vc_runtime(&args.installer_config).context(LoadConfigSnafu)?;
    let vc_runtime = crate::vc_runtime::derive(
        entries
            .iter()
            .filter(|e| e.kind == EntryKind::InstalledFile)
            .map(|e| content.join(&e.path))
            .chain([uninstall.clone()]),
        if architecture(&args.target)? == "x64" {
            Architecture::X64
        } else {
            Architecture::Arm64
        },
        &options,
    )
    .context(DeriveVcRuntimeSnafu)?;
    let vc_redist = if let Some(requirement) = vc_runtime {
        let source = match &args.vc_redist {
            VcRedistSource::Auto if !matches!(args.webview2, WebView2Source::Fixed(_)) => None,
            VcRedistSource::Download => None,
            VcRedistSource::Auto | VcRedistSource::Offline => Some(args.app_dir.join(format!(
                "vc_redist.{}.exe",
                requirement.architecture.label()
            ))),
            VcRedistSource::Embed(file) => Some(file.clone()),
        };
        Some(if let Some(source) = source {
            collect::inspect(&source).context(CollectInputsSnafu)?;
            let destination = format!(
                ".nyanpasu-aux/vc_redist.{}.exe",
                requirement.architecture.label()
            );
            copy(&source, &content.join(&destination))?;
            entries.push(digest(
                &content.join(&destination),
                &destination,
                EntryKind::VcRedist,
            )?);
            VcRedistMode::Embed
        } else {
            VcRedistMode::Download
        })
    } else {
        None
    };
    let manifest = InstallManifest {
        vc_runtime,
        vc_redist,
        format_version: FORMAT_VERSION,
        product_name: config.product_name.clone(),
        version: config.version.clone(),
        identifier: config.identifier.clone(),
        manufacturer: config.manufacturer.clone(),
        main_binary_name: config.executable.clone(),
        install_mode: config.install_mode,
        allow_downgrades: config.allow_downgrades,
        webview2: args.webview2.mode(),
        installer,
        entries,
        uninstaller: Some(uninstaller),
    };
    let payload_path = staging.path().join("payload.zst");
    let payload_file = File::create(&payload_path).context(WriteFileSnafu {
        path: &payload_path,
    })?;
    write_payload(payload_file, &manifest, |entry| {
        File::open(content.join(&entry.path))
    })
    .context(BuildPayloadSnafu)?;

    let setup_path = staging.path().join(&filename);
    let setup_bytes = head;
    let payload_offset = setup_bytes.len() as u64;
    fs::write(&setup_path, &setup_bytes).context(WriteFileSnafu { path: &setup_path })?;
    let mut setup = OpenOptions::new()
        .write(true)
        .open(&setup_path)
        .context(WriteFileSnafu { path: &setup_path })?;
    setup
        .seek(SeekFrom::End(0))
        .context(WriteFileSnafu { path: &setup_path })?;
    let mut compressed = File::open(&payload_path).context(ReadFileSnafu {
        path: &payload_path,
    })?;
    let payload_len =
        io::copy(&mut compressed, &mut setup).context(WriteFileSnafu { path: &setup_path })?;
    Placeholder::patch_writer(&setup_bytes, &mut setup, payload_offset, payload_len)
        .context(ReadLocatorSnafu)?;
    drop(setup);
    sign(&[(setup_path.clone(), Role::Setup)])?;

    let zip_name = format!("{}.nsis.zip", filename.strip_suffix(".exe").unwrap());
    let zip_path = staging.path().join(&zip_name);
    if args.updater_zip {
        let file = File::create(&zip_path).context(WriteFileSnafu { path: &zip_path })?;
        let mut zip = ZipWriter::new(file);
        zip.start_file(&filename, SimpleFileOptions::default())
            .context(CreateZipSnafu { path: &zip_path })?;
        let mut setup = File::open(&setup_path).context(ReadFileSnafu { path: &setup_path })?;
        io::copy(&mut setup, &mut zip).context(WriteFileSnafu { path: &zip_path })?;
        zip.finish().context(CreateZipSnafu { path: &zip_path })?;
    }
    let setup = out.join(&filename);
    fs::rename(&setup_path, &setup).context(PublishArtifactSnafu { path: &setup })?;
    let updater_zip = if args.updater_zip {
        let output = out.join(zip_name);
        fs::rename(&zip_path, &output).context(PublishArtifactSnafu { path: &output })?;
        Some(output)
    } else {
        None
    };
    Ok(PackOutput {
        setup,
        updater_zip,
        manifest,
    })
}

/// The installed files `[signing]` names, in installation order, besides the
/// app, which is always signed. A file that already carries a signature is
/// refused rather than signed over: it is a vendor's, such as wintun.dll's.
fn signed_files(
    signing: &config::SigningOptions,
    files: &[SourceFile],
    main_exe: &str,
    content: &Path,
    config: &config::PackageManifest,
    target: &str,
    config_dir: &Path,
) -> Result<Vec<(PathBuf, Role)>, Error> {
    let options = glob::MatchOptions {
        case_sensitive: false,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    let patterns = signing
        .files
        .iter()
        .map(|pattern| glob::Pattern::new(pattern).context(ParseSigningPatternSnafu { pattern }))
        .collect::<Result<Vec<_>, _>>()?;
    let mut sidecars = Vec::new();
    for base in &config.tauri_sidecars {
        let file =
            collect::external_binary(base, target, config_dir).context(CollectInputsSnafu)?;
        sidecars.push(file.destination);
    }
    let mut matched = vec![false; patterns.len()];
    let mut round = Vec::new();
    for file in files.iter().filter(|f| f.kind == EntryKind::InstalledFile) {
        let mut listed = false;
        for (pattern, matched) in patterns.iter().zip(&mut matched) {
            if pattern.matches_with(&file.destination, options) {
                *matched = true;
                listed = true;
            }
        }
        if !listed || file.destination.eq_ignore_ascii_case(main_exe) {
            continue;
        }
        let path = content.join(&file.destination);
        let bytes = fs::read(&path).context(ReadFileSnafu { path: &path })?;
        if sign::is_signed(&bytes).context(InspectSignedSnafu { path: &path })? {
            return Err(Error::ReplaceSignature {
                file: file.destination.clone(),
            });
        }
        let role = if sidecars.contains(&file.destination) {
            Role::Sidecar
        } else {
            Role::Resource
        };
        round.push((path, role));
    }
    if let Some(index) = matched.iter().position(|m| !m) {
        return Err(Error::SelectSigned {
            pattern: signing.files[index].clone(),
        });
    }
    Ok(round)
}

/// Auto embeds in fixed-runtime bundles and downloads in other bundles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VcRedistSource {
    Auto,
    Embed(PathBuf),
    Offline,
    Download,
}
impl FromStr for VcRedistSource {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == "auto" {
            return Ok(Self::Auto);
        }
        if value == "embed" {
            return Ok(Self::Offline);
        }
        if value == "download" {
            return Ok(Self::Download);
        }
        value
            .strip_prefix("embed=")
            .filter(|v| !v.is_empty())
            .map(|p| Self::Embed(p.into()))
            .ok_or_else(|| Error::ValidateVcRedist {
                value: value.into(),
            })
    }
}
