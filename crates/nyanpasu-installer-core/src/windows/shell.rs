use super::{WindowsFs, pc, wide};
use crate::{
    integration::{Shell, Shortcut, ShortcutLocation},
    model::Scope,
    plugins::Folders,
    transaction::Fs,
};

use std::{
    io,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ, StructuredStorage::PROPVARIANT,
        },
        UI::Shell::{PropertiesSystem::IPropertyStore, *},
    },
    core::{GUID, Interface},
};
const AUMID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};
// IShellLink rejects verbatim paths returned by filesystem canonicalization.
// Keep UTF-16 intact and translate only the two ordinary filesystem prefixes.
fn shell_path(path: &Path) -> Vec<u16> {
    let value = wide(path);
    if value.starts_with(&wide(r"\\?\UNC\")[..8]) {
        [vec![b'\\' as u16; 2], value[8..].to_vec()].concat()
    } else if value.starts_with(&wide(r"\\?\")[..4])
        && value.get(5) == Some(&(b':' as u16))
        && value.get(6) == Some(&(b'\\' as u16))
    {
        value[4..].to_vec()
    } else {
        value
    }
}
struct Apartment;
impl Apartment {
    fn new() -> io::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(io::Error::other)?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}
fn known(id: &GUID) -> io::Result<PathBuf> {
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
        let path = ptr.to_string().map_err(io::Error::other);
        CoTaskMemFree(Some(ptr.0.cast()));
        path.map(PathBuf::from)
    }
}
#[derive(Default)]
pub struct KnownFolders;
impl KnownFolders {
    pub fn defaults(&self, product: &str) -> io::Result<crate::wizard::Defaults> {
        let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        Ok(crate::wizard::Defaults {
            current_user: known(&FOLDERID_LocalAppData)?.join(product),
            all_users: known(&FOLDERID_ProgramFiles)?.join(product),
            language: crate::integration::language_id(&language.to_string()).to_string(),
        })
    }
    pub fn shortcut_directory(scope: Scope, location: ShortcutLocation) -> io::Result<PathBuf> {
        known(&match (scope, location) {
            (Scope::CurrentUser, ShortcutLocation::Desktop) => FOLDERID_Desktop,
            (Scope::AllUsers, ShortcutLocation::Desktop) => FOLDERID_PublicDesktop,
            (Scope::CurrentUser, ShortcutLocation::StartMenu) => FOLDERID_Programs,
            (Scope::AllUsers, ShortcutLocation::StartMenu) => FOLDERID_CommonPrograms,
        })
    }
}
impl Folders for KnownFolders {
    fn resolve(&mut self, template: &str) -> io::Result<PathBuf> {
        let (token, suffix) = template
            .split_once('}')
            .ok_or_else(|| io::Error::other("missing Known Folder token"))?;
        let id = match token {
            "{ProgramData" => FOLDERID_ProgramData,
            "{AppData" => FOLDERID_RoamingAppData,
            "{LocalAppData" => FOLDERID_LocalAppData,
            _ => return Err(io::Error::other("unknown Known Folder token")),
        };
        let suffix = suffix
            .strip_prefix('/')
            .or_else(|| suffix.strip_prefix('\\'))
            .ok_or_else(|| io::Error::other("cleanup must be below Known Folder root"))?
            .replace('\\', "/");
        nyanpasu_installer_format::manifest::validate_relative_path(&suffix)
            .map_err(io::Error::other)?;
        let path = known(&id)?.join(suffix);
        WindowsFs::reject_reparse(&path)?;
        Ok(path)
    }
}
/// Links use Known Folders in production; `in_directory` limits safe adapter tests.
#[derive(Default)]
pub struct WindowsShell {
    directory: Option<PathBuf>,
}
impl WindowsShell {
    pub fn in_directory(directory: PathBuf) -> Self {
        Self {
            directory: Some(directory),
        }
    }
    fn path(&self, scope: Scope, location: ShortcutLocation, name: &str) -> io::Result<PathBuf> {
        if name.contains(['/', '\\']) {
            return Err(io::Error::other("shortcut name contains path separator"));
        }
        nyanpasu_installer_format::manifest::validate_relative_path(name)
            .map_err(io::Error::other)?;
        Ok(self
            .directory
            .clone()
            .map(Ok)
            .unwrap_or_else(|| KnownFolders::shortcut_directory(scope, location))?
            .join(format!("{name}.lnk")))
    }
    pub fn read_file(path: &Path) -> io::Result<Shortcut> {
        let _apartment = Apartment::new()?;
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(io::Error::other)?;
            let persist: IPersistFile = link.cast().map_err(io::Error::other)?;
            persist
                .Load(pc(&wide(path)), STGM_READ)
                .map_err(io::Error::other)?;
            let mut target = vec![0; 32768];
            let mut args = vec![0; 32768];
            link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
                .map_err(io::Error::other)?;
            link.GetArguments(&mut args).map_err(io::Error::other)?;
            let properties: IPropertyStore = link.cast().map_err(io::Error::other)?;
            let id = properties.GetValue(&AUMID).map_err(io::Error::other)?;
            let text = |buf: &[u16]| {
                String::from_utf16_lossy(
                    &buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())],
                )
            };
            Ok(Shortcut {
                // The integration journal compares against Fs-normalized plan paths.
                target: WindowsFs::default().normalize(Path::new(&text(&target)))?,
                arguments: text(&args),
                app_user_model_id: if id.is_empty() {
                    String::new()
                } else {
                    id.to_string()
                },
            })
        }
    }
    pub fn write_file(path: &Path, shortcut: &Shortcut) -> io::Result<()> {
        let _apartment = Apartment::new()?;
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("missing link parent"))?;
        std::fs::create_dir_all(parent)?;
        let temporary = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(io::Error::other)?;
            link.SetPath(pc(&shell_path(&shortcut.target)))
                .map_err(io::Error::other)?;
            link.SetArguments(pc(&wide(&shortcut.arguments)))
                .map_err(io::Error::other)?;
            if let Some(dir) = shortcut.target.parent() {
                link.SetWorkingDirectory(pc(&shell_path(dir)))
                    .map_err(io::Error::other)?;
            }
            let properties: IPropertyStore = link.cast().map_err(io::Error::other)?;
            properties
                .SetValue(
                    &AUMID,
                    &PROPVARIANT::from(shortcut.app_user_model_id.as_str()),
                )
                .map_err(io::Error::other)?;
            properties.Commit().map_err(io::Error::other)?;
            let persist: IPersistFile = link.cast().map_err(io::Error::other)?;
            persist
                .Save(pc(&wide(&temporary)), true)
                .map_err(io::Error::other)?;
        }
        WindowsFs::replace(&temporary, path)
    }
}
impl Shell for WindowsShell {
    fn read_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
    ) -> io::Result<Option<Shortcut>> {
        let path = self.path(scope, location, name)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        Self::read_file(&path).map(Some)
    }
    fn write_shortcut(
        &mut self,
        scope: Scope,
        location: ShortcutLocation,
        name: &str,
        shortcut: Option<&Shortcut>,
    ) -> io::Result<()> {
        let path = self.path(scope, location, name)?;
        if let Some(shortcut) = shortcut {
            Self::write_file(&path, shortcut)
        } else {
            // Unpin verbs are unsupported on current Windows; see README decision.
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
}
