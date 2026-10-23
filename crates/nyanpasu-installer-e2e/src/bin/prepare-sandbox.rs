//! Packs fixtures only; the real-identity executable is run exclusively by the Sandbox driver.
fn main() {
    #[cfg(windows)]
    nyanpasu_installer_e2e::fixture::prepare_sandbox();
    #[cfg(not(windows))]
    panic!("Sandbox fixture preparation requires Windows");
}
