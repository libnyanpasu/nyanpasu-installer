use super::{WindowsCommands, WindowsRegistry};
use crate::{
    detect::{Hive, Registry, Value},
    download::Download,
    events::{DependencyKind, Events},
    model::WebViewMode,
    payload::Auxiliary,
    plugins::WebView,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
/// A separate bounded payload reader supplies the embedded prerequisite before staging.
pub struct WindowsWebView {
    auxiliary: Box<dyn Auxiliary>,
    directory: Option<tempfile::TempDir>,
    download: Box<dyn Download>,
}
impl WindowsWebView {
    pub fn new(auxiliary: Box<dyn Auxiliary>) -> Self {
        Self::with_download(auxiliary, Box::new(super::download::WindowsDownload))
    }
    /// Override acquisition without making network calls in adapter tests.
    pub fn with_download(auxiliary: Box<dyn Auxiliary>, download: Box<dyn Download>) -> Self {
        Self {
            auxiliary,
            download,
            directory: None,
        }
    }
}
impl WebView for WindowsWebView {
    fn installed(&mut self) -> io::Result<Option<String>> {
        // Microsoft distribution guidance; 0.0.0.0 is not an installed runtime.
        let key = r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        for hive in [Hive::LocalMachine32, Hive::LocalMachine, Hive::CurrentUser] {
            if let Some(values) = WindowsRegistry.read_key(hive, key)?
                && let Some(Value::String(version)) = values.get("pv")
                && !version.is_empty()
                && version != "0.0.0.0"
            {
                return Ok(Some(version.clone()));
            }
        }
        Ok(None)
    }
    fn obtain(&mut self, mode: &WebViewMode, events: &mut dyn Events) -> io::Result<PathBuf> {
        let dir = tempfile::Builder::new()
            .prefix("nyanpasu-webview-")
            .tempdir()?;
        let path = dir.path().join("MicrosoftEdgeWebview2Setup.exe");
        match mode {
            WebViewMode::Embed => {
                let bytes = self
                    .auxiliary
                    .read(nyanpasu_installer_format::EntryKind::WebView2Bootstrapper)?
                    .ok_or_else(|| io::Error::other("missing WebView2 bootstrapper"))?;
                fs::write(&path, bytes)?;
            }
            WebViewMode::Download => self.download.download(
                "https://go.microsoft.com/fwlink/p/?LinkId=2124703",
                &path,
                DependencyKind::WebView2,
                events,
            )?,
            WebViewMode::Fixed => unreachable!(),
        }
        self.directory = Some(dir);
        Ok(path)
    }
    fn install(&mut self, path: &Path) -> io::Result<()> {
        use crate::plugins::{Commands, RunAs};
        let code = WindowsCommands.run(path, &["/silent", "/install"], RunAs::Current)?;
        if code != 0 {
            return Err(io::Error::other(format!(
                "WebView2 bootstrapper exited with {code}"
            )));
        }
        Ok(())
    }
}
