use super::{pc, wide, win};
use crate::detect::{Change, Hive, Key, Mutation, Registry, Value};
use std::io;
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS},
        System::Registry::*,
    },
    core::{PCWSTR, PWSTR},
};
#[derive(Default)]
pub struct WindowsRegistry;
struct OwnedKey(HKEY);
impl Drop for OwnedKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}
fn root(hive: Hive) -> (HKEY, REG_SAM_FLAGS) {
    match hive {
        Hive::CurrentUser => (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        Hive::LocalMachine => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        Hive::LocalMachine32 => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        Hive::ClassesRoot => (HKEY_CLASSES_ROOT, KEY_WOW64_64KEY),
    }
}
fn open(hive: Hive, path: &str, access: REG_SAM_FLAGS) -> io::Result<Option<OwnedKey>> {
    let (root, view) = root(hive);
    let mut key = HKEY::default();
    let code = unsafe { RegOpenKeyExW(root, pc(&wide(path)), None, access | view, &mut key) };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    win(code)?;
    Ok(Some(OwnedKey(key)))
}
impl WindowsRegistry {
    fn replace(&mut self, hive: Hive, path: &str, value: Option<&Key>) -> io::Result<()> {
        let (root, view) = root(hive);
        let Some(values) = value else {
            let code = unsafe { RegDeleteKeyExW(root, pc(&wide(path)), view.0, None) };
            return if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                win(code)
            };
        };
        let old = self.read_key(hive, path)?.unwrap_or_default();
        let mut key = HKEY::default();
        win(unsafe {
            RegCreateKeyExW(
                root,
                pc(&wide(path)),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE | view,
                None,
                &mut key,
                None,
            )
        })?;
        let key = OwnedKey(key);
        for name in old.keys().filter(|n| !values.contains_key(*n)) {
            win(unsafe { RegDeleteValueW(key.0, pc(&wide(name))) })?;
        }
        for (name, value) in values {
            set(&key, name, value)?;
        }
        win(unsafe { RegFlushKey(key.0) })
    }
}

fn set(key: &OwnedKey, name: &str, value: &Value) -> io::Result<()> {
    let (kind, bytes) = match value {
        Value::String(v) => (
            REG_SZ,
            wide(v)
                .iter()
                .flat_map(|c| c.to_le_bytes())
                .collect::<Vec<_>>(),
        ),
        Value::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
        Value::Raw { kind, bytes } => (REG_VALUE_TYPE(*kind), bytes.clone()),
    };
    win(unsafe { RegSetValueExW(key.0, pc(&wide(name)), None, kind, Some(&bytes)) })?;
    Ok(())
}
fn values(key: &OwnedKey) -> io::Result<Key> {
    let mut values = Key::new();
    let mut index = 0;
    loop {
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 4096];
        let mut name_len = name.len() as u32;
        let mut len = data.len() as u32;
        let mut kind = 0;
        let mut code = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        if code == ERROR_NO_MORE_ITEMS {
            break;
        }
        if code == ERROR_MORE_DATA {
            data.resize(len as usize, 0);
            name_len = name.len() as u32;
            code = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut len),
                )
            };
        }
        win(code)?;
        data.truncate(len as usize);
        let value = if kind == REG_SZ.0 {
            if data.len() % 2 != 0 {
                return Err(io::Error::other("odd UTF-16 registry value length"));
            }
            let mut text: Vec<_> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while text.last() == Some(&0) {
                text.pop();
            }
            Value::String(String::from_utf16(&text).map_err(io::Error::other)?)
        } else if kind == REG_DWORD.0 && data.len() == 4 {
            Value::Dword(u32::from_le_bytes(data.try_into().unwrap()))
        } else {
            Value::Raw { kind, bytes: data }
        };
        values.insert(
            String::from_utf16(&name[..name_len as usize]).map_err(io::Error::other)?,
            value,
        );
        index += 1;
    }
    Ok(values)
}

impl Registry for WindowsRegistry {
    fn product_guard(&self, id: &str) -> io::Result<Box<dyn crate::detect::ProductGuard>> {
        use sha2::{Digest, Sha256};
        use windows::Win32::{
            Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0},
            System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        };
        struct Lease(super::Handle);
        impl crate::detect::ProductGuard for Lease {}
        impl Drop for Lease {
            fn drop(&mut self) {
                unsafe {
                    let _ = ReleaseMutex(self.0.0);
                }
            }
        }
        let name = format!(
            r"Global\NyanpasuInstaller-{:x}",
            Sha256::digest(id.to_lowercase().as_bytes())
        );
        let handle = super::Handle(
            unsafe { CreateMutexW(None, false, pc(&wide(name))) }
                .map_err(super::os_error)
                .map_err(|e| {
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "another account holds the product lock",
                        )
                    } else {
                        e
                    }
                })?,
        );
        match unsafe { WaitForSingleObject(handle.0, 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Box::new(Lease(handle))),
            _ => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another installation is running",
            )),
        }
    }
    fn subkeys(&mut self, hive: Hive, path: &str) -> io::Result<Vec<String>> {
        let Some(key) = open(hive, path, KEY_ENUMERATE_SUB_KEYS)? else {
            return Ok(vec![]);
        };
        let mut keys = vec![];
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let code = unsafe {
                RegEnumKeyExW(
                    key.0,
                    keys.len() as u32,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if code == ERROR_NO_MORE_ITEMS {
                break;
            }
            win(code)?;
            keys.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        Ok(keys)
    }
    fn account(&self) -> io::Result<String> {
        super::commands::current_sid()
    }
    fn interactive_key(&mut self, path: &str) -> io::Result<Option<Key>> {
        match self.interactive_account() {
            Ok(sid) => user_key(&sid, path),
            Err(_) => self.read_key(Hive::CurrentUser, path),
        }
    }
    fn interactive_account(&self) -> io::Result<String> {
        super::commands::shell_user_sid()
    }
    fn compare_write(&mut self, c: Change<'_>) -> io::Result<Mutation> {
        use windows::Win32::{
            Foundation::{CloseHandle, HANDLE},
            Storage::FileSystem::{CommitTransaction, CreateTransaction},
        };
        struct Transaction(HANDLE);
        impl Drop for Transaction {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let tx = Transaction(unsafe {
            CreateTransaction(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                PCWSTR::null(),
            )?
        });
        let (root, view) = root(c.hive);
        let create = |path: &str| -> io::Result<OwnedKey> {
            let mut key = HKEY::default();
            win(unsafe {
                RegCreateKeyTransactedW(
                    root,
                    pc(&wide(path)),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_QUERY_VALUE | view,
                    None,
                    &mut key,
                    None,
                    tx.0,
                    None,
                )
            })?;
            Ok(OwnedKey(key))
        };
        let key = create(c.path)?;
        if let Some(status) = c.compare(&values(&key)?) {
            return Ok(status);
        }
        if let Some((path, value)) = c.intent {
            set(&create(path)?, "Undo", value)?;
        }
        if let Some(v) = c.new {
            set(&key, c.name, v)?;
        } else {
            win(unsafe { RegDeleteValueW(key.0, pc(&wide(c.name))) })?;
        }
        drop(key);
        unsafe {
            CommitTransaction(tx.0)?;
        }
        Ok(Mutation::Written)
    }

    fn notify_environment(&mut self) {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::*,
        };
        let text = wide("Environment");
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                2000,
                None,
            );
        }
    }
    fn set_value(&mut self, hive: Hive, path: &str, name: &str, value: &Value) -> io::Result<()> {
        let (root, view) = root(hive);
        let mut key = HKEY::default();
        win(unsafe {
            RegCreateKeyExW(
                root,
                pc(&wide(path)),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE | view,
                None,
                &mut key,
                None,
            )
        })?;
        let key = OwnedKey(key);
        set(&key, name, value)?;
        win(unsafe { RegFlushKey(key.0) })
    }
    fn read_key(&mut self, hive: Hive, path: &str) -> io::Result<Option<Key>> {
        let Some(key) = open(hive, path, KEY_READ)? else {
            return Ok(None);
        };
        values(&key).map(Some)
    }
    fn write_key(&mut self, hive: Hive, path: &str, value: Option<&Key>) -> io::Result<()> {
        let old = self.read_key(hive, path)?;
        if let Err(error) = self.replace(hive, path, value) {
            if let Err(restore) = self.replace(hive, path, old.as_ref()) {
                return Err(io::Error::other(format!(
                    "{error}; registry recovery: {restore}"
                )));
            }
            return Err(error);
        }
        Ok(())
    }
    fn remove_value(&mut self, hive: Hive, path: &str, name: &str) -> io::Result<()> {
        let Some(key) = open(hive, path, KEY_SET_VALUE)? else {
            return Ok(());
        };
        let code = unsafe { RegDeleteValueW(key.0, pc(&wide(name))) };
        if code == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            win(code)
        }
    }
    fn remove_tree(&mut self, hive: Hive, path: &str) -> io::Result<()> {
        let Some(key) = open(hive, path, KEY_READ | KEY_WRITE | REG_SAM_FLAGS(0x10000))? else {
            return Ok(());
        };
        win(unsafe { RegDeleteTreeW(key.0, PCWSTR::null()) })?;
        drop(key);
        let (root, view) = root(hive);
        win(unsafe { RegDeleteKeyExW(root, pc(&wide(path)), view.0, None) })
    }
}

pub(super) fn user_key(sid: &str, path: &str) -> io::Result<Option<Key>> {
    let mut key = HKEY::default();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_USERS,
            pc(&wide(format!(r"{sid}\{path}"))),
            None,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    win(result)?;
    values(&OwnedKey(key)).map(Some)
}
