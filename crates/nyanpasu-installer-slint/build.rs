use slint_build::{CompilerConfiguration, DefaultTranslationContext};

fn main() {
    // The shared `.slint` library, imported as "@nyanpasu-slint".
    let library = std::env::var_os("DEP_NYANPASU_SLINT_PROJECT").unwrap();
    let config = CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_library_paths([("nyanpasu-slint".into(), library.into())].into())
        .with_bundled_translations("translations")
        .with_default_translation_context(DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/installer.slint", config)
        .expect("the installer UI compiles");
}
