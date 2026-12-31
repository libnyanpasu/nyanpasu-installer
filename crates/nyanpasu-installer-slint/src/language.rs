pub(crate) use nyanpasu_installer_core::integration::Language;
/// Map regional sublanguages to the bundled translations.
pub fn system_language() -> &'static str {
    #[cfg(windows)]
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    #[cfg(not(windows))]
    let id = 1033u16;
    let primary = id & 0x3ff;
    let lcid = if primary == 4 {
        if matches!(id >> 10, 1 | 3 | 5) {
            1028
        } else {
            2052
        }
    } else {
        1024 | primary
    };
    Language::from_id(&lcid.to_string()).locale()
}
