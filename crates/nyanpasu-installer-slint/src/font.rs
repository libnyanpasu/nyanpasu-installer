//! Slint shapes text without a locale. On Windows Fontique asks DirectWrite
//! about just one sample per script, so even English needs a complete Han
//! fallback list: a font for 今 need not have 简.
use crate::language::Language;
use slint::fontique_012::{
    fontique::{FallbackKey, FamilyId, Script},
    shared_collection,
};
use std::cell::RefCell;

// In fallback order, keyed by the canonical bundled locale.
const CJK: [(&str, &str); 4] = [
    ("zh_CN", "Microsoft YaHei UI"),
    ("zh_TW", "Microsoft JhengHei UI"),
    ("ja", "Yu Gothic UI"),
    ("ko", "Malgun Gothic"),
];

struct Family {
    locale: &'static str,
    name: &'static str,
    id: FamilyId,
}

struct Fonts {
    available: Vec<Family>,
    original: [(FallbackKey, Vec<FamilyId>); 4],
    current: Option<&'static str>,
}

impl Fonts {
    fn system() -> Self {
        let mut collection = shared_collection();
        let available = CJK
            .into_iter()
            .filter_map(|(locale, name)| {
                collection
                    .family_id(name)
                    .map(|id| Family { locale, name, id })
            })
            .collect();
        let original = [*b"Hani", *b"Hira", *b"Kana", *b"Hang"].map(|script| {
            let key = FallbackKey::new(Script::from_bytes(script), None);
            (key, collection.fallback_families(key).collect())
        });
        Self {
            available,
            original,
            current: None,
        }
    }

    fn family(&self, locale: &str) -> &'static str {
        self.available
            .iter()
            .find(|f| f.locale == locale)
            .map_or("", |f| f.name)
    }

    fn select(&mut self, locale: &'static str) {
        if self.current == Some(locale) {
            return;
        }
        let mut collection = shared_collection();
        for (key, original) in &self.original {
            let preferred = match &key.script().to_bytes() {
                b"Hira" | b"Kana" => "ja",
                b"Hang" => "ko",
                _ => locale,
            };
            let mut ids = Vec::new();
            let first = self.available.iter().find(|f| f.locale == preferred);
            for id in first
                .into_iter()
                .chain(&self.available)
                .map(|f| f.id)
                .chain(original.iter().copied())
            {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if !ids.is_empty() {
                collection.set_fallbacks(*key, ids.into_iter());
            }
        }
        self.current = Some(locale);
    }
}

// The shared Slint collection belongs to the UI thread's platform context.
thread_local! {
    static FONTS: RefCell<Fonts> = RefCell::new(Fonts::system());
}

pub fn family(language: Language) -> &'static str {
    FONTS.with_borrow(|fonts| fonts.family(language.locale()))
}

pub fn configure(language: Language) {
    FONTS.with_borrow_mut(|fonts| fonts.select(language.locale()));
}

pub fn select_language(language: Language) -> &'static str {
    configure(language);
    // Slint registers the bundled translations when the first window is created.
    let result = slint::select_bundled_translation(language.locale());
    debug_assert!(result.is_ok(), "{result:?}");
    family(language)
}
