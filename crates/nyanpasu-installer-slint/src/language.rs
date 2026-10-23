use slint::SharedString;
use strum::{EnumIter, FromRepr, IntoEnumIterator};

#[derive(Clone, Copy, EnumIter, FromRepr)]
#[repr(u8)]
pub(crate) enum Language {
    English = 0,
    Japanese = 1,
    Korean = 2,
    Russian = 3,
    SimplifiedChinese = 4,
    TraditionalChinese = 5,
}
impl Language {
    pub fn locale(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Russian => "ru",
            Self::SimplifiedChinese => "zh_CN",
            Self::TraditionalChinese => "zh_TW",
        }
    }
    pub fn from_id(id: &str) -> Self {
        match id {
            "1041" | "ja" => Self::Japanese,
            "1042" | "ko" => Self::Korean,
            "1049" | "ru" => Self::Russian,
            "2052" | "zh_CN" => Self::SimplifiedChinese,
            "1028" | "zh_TW" => Self::TraditionalChinese,
            _ => Self::English,
        }
    }
    pub fn names() -> Vec<SharedString> {
        Self::iter()
            .map(|language| {
                match language {
                    Self::English => "English",
                    Self::Japanese => "日本語",
                    Self::Korean => "한국어",
                    Self::Russian => "Русский",
                    Self::SimplifiedChinese => "简体中文",
                    Self::TraditionalChinese => "繁體中文",
                }
                .into()
            })
            .collect()
    }
}

/// System UI locale mapped to one of the six bundled translations.
pub fn system_language() -> &'static str {
    #[cfg(windows)]
    let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    #[cfg(not(windows))]
    let id = 1033u16;
    match id & 0x3ff {
        0x11 => "ja",
        0x12 => "ko",
        0x19 => "ru",
        0x04 if matches!(id >> 10, 1 | 3 | 5) => "zh_TW",
        0x04 => "zh_CN",
        _ => "en",
    }
}
