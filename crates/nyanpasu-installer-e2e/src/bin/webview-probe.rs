//! Query the production WebView2 detector without installing a prerequisite.
fn main() {
    #[cfg(windows)]
    {
        use nyanpasu_installer_core::{
            payload::Auxiliary, plugins::WebView, windows::WindowsWebView,
        };
        struct None;
        impl Auxiliary for None {
            fn read(
                &mut self,
                _: nyanpasu_installer_format::EntryKind,
            ) -> std::io::Result<Option<Vec<u8>>> {
                Ok(Option::None)
            }
        }
        let installed = WindowsWebView::new(Box::new(None))
            .installed()
            .unwrap()
            .is_some();
        println!("{}", serde_json::json!({"installed": installed}));
    }
    #[cfg(not(windows))]
    panic!("WebView2 detection requires Windows");
}
