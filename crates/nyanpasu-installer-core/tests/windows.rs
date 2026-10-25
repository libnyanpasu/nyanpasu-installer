//! Safe adapter tests: private temporary files and one random HKCU subtree only.
#![cfg(windows)]
use nyanpasu_installer_core::{
    detect::{Hive, Key, Registry, Value},
    integration::{Shell, Shortcut, ShortcutLocation},
    model::Scope,
    transaction::Fs,
    windows::{WindowsFs, WindowsRegistry, WindowsShell},
};
use std::{io::Write, path::Path};

#[test]
fn filesystem_unique_work_normalization_atomic_io_and_locked_cleanup() {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut fs = WindowsFs::default();
    let a = fs.work_dir(root).unwrap();
    let b = fs.work_dir(root).unwrap();
    assert!(WindowsFs::default().lock_install(root).is_err());
    assert_ne!(a, b);
    fs.validate_path(root, "safe.txt").unwrap();
    assert!(fs.validate_path(root, "../outside").is_err());
    let source = a.join("old.bin");
    let target = root.join("new.bin");
    let mut writer = fs.create_file(&source).unwrap();
    writer.write_all(b"content").unwrap();
    writer.flush().unwrap();
    drop(writer);
    fs.rename(&source, &target).unwrap();
    assert_eq!(fs.read_file(&target).unwrap().unwrap(), b"content");
    fs.write_file(&source, &mut b"replacement".as_slice())
        .unwrap();
    assert!(fs.rename(&source, &target).is_err());
    assert!(fs.same_directory(root, &root.join(".")).unwrap());
    assert!(
        fs.same_directory(root, Path::new(&root.to_string_lossy().to_uppercase()))
            .unwrap()
    );
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&source)
        .unwrap();
    assert!(fs.remove_tree(&a).is_err());
    drop(locked);
    fs.remove_tree(&a).unwrap();
    fs.remove_tree(&b).unwrap();
    assert!(target.exists());
}

#[test]
fn registry_values_round_trip_and_removal_in_throwaway_hkcu_key() {
    let random = tempfile::Builder::new()
        .prefix("nyanpasu-installer-tests-")
        .tempdir()
        .unwrap();
    let path = format!(
        r"Software\{}",
        random.path().file_name().unwrap().to_string_lossy()
    );
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = WindowsRegistry.remove_tree(Hive::CurrentUser, &self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    let mut registry = WindowsRegistry;
    let values: Key = [
        ("".into(), Value::String("test default".into())),
        ("Count".into(), Value::Dword(123)),
        (
            "Binary".into(),
            Value::Raw {
                kind: 3,
                bytes: vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            },
        ),
        ("日本語".into(), Value::String("測試".into())),
    ]
    .into();
    registry
        .write_key(Hive::CurrentUser, &path, Some(&values))
        .unwrap();
    assert_eq!(
        registry.read_key(Hive::CurrentUser, &path).unwrap(),
        Some(values)
    );
    registry
        .remove_value(Hive::CurrentUser, &path, "Count")
        .unwrap();
    assert!(
        !registry
            .read_key(Hive::CurrentUser, &path)
            .unwrap()
            .unwrap()
            .contains_key("Count")
    );
    registry.write_key(Hive::CurrentUser, &path, None).unwrap();
    assert!(
        registry
            .read_key(Hive::CurrentUser, &path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn normalized_paths_are_not_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("not yet created").join("Clash Nyanpasu");
    for path in [dir.path().to_path_buf(), missing] {
        let normalized = WindowsFs::default().normalize(&path).unwrap();
        // These paths are shown to the user and written to the registry.
        assert!(
            !normalized.to_string_lossy().starts_with(r"\\?\"),
            "{}",
            normalized.display()
        );
        assert!(normalized.is_absolute());
    }
}

#[test]
fn shell_links_accept_filesystem_normalized_targets() {
    let dir = tempfile::tempdir().unwrap();
    let target = WindowsFs::default()
        .normalize(dir.path())
        .unwrap()
        .join("never-executed.exe");
    let shortcut = Shortcut {
        target: target.clone(),
        arguments: String::new(),
        app_user_model_id: "invalid.nyanpasu.normalized-path.test".into(),
    };
    let path = dir.path().join("Normalized.lnk");
    WindowsShell::write_file(&path, &shortcut).unwrap();
    let read = WindowsShell::read_file(&path).unwrap();
    assert!(
        WindowsFs::default()
            .same_directory(&read.target, &target)
            .unwrap()
    );
    assert_eq!(read.app_user_model_id, shortcut.app_user_model_id);
}

#[test]
fn shell_link_target_arguments_and_aumid_round_trip_only_in_temp() {
    let dir = tempfile::tempdir().unwrap();
    let mut shell = WindowsShell::in_directory(dir.path().to_owned());
    let shortcut = Shortcut {
        target: dir.path().join("never-executed.exe"),
        arguments: r#""a b" "/x""#.into(),
        app_user_model_id: "invalid.nyanpasu.adapter.test".into(),
    };
    shell
        .write_shortcut(
            Scope::CurrentUser,
            ShortcutLocation::Desktop,
            "Adapter Test",
            Some(&shortcut),
        )
        .unwrap();
    assert_eq!(
        shell
            .read_shortcut(
                Scope::CurrentUser,
                ShortcutLocation::Desktop,
                "Adapter Test"
            )
            .unwrap(),
        Some(Shortcut {
            target: WindowsFs::default().normalize(&shortcut.target).unwrap(),
            ..shortcut
        })
    );
    shell
        .write_shortcut(
            Scope::CurrentUser,
            ShortcutLocation::Desktop,
            "Adapter Test",
            None,
        )
        .unwrap();
    assert!(!dir.path().join("Adapter Test.lnk").exists());
}

#[test]
fn partial_cleanup_with_a_locked_backup_keeps_the_commit_marker() {
    use nyanpasu_installer_core::{
        events::{Event, Events},
        transaction,
    };
    use std::os::windows::fs::OpenOptionsExt;
    #[derive(Default)]
    struct Warnings(Vec<Event>);
    impl Events for Warnings {
        fn emit(&mut self, e: Event) {
            self.0.push(e);
        }
        fn cancelled(&self) -> bool {
            false
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let mut fs = WindowsFs::default();
    let work = fs.work_dir(temp.path()).unwrap();
    fs.create_dir(&work.join("backup")).unwrap();
    fs.create_dir(&work.join("staging")).unwrap();
    fs.write_file(&work.join("committed"), &mut b"committed".as_slice())
        .unwrap();
    fs.write_file(
        &work.join("journal.json"),
        &mut b"must never be replayed".as_slice(),
    )
    .unwrap();
    let backup = work.join("backup/old.bin");
    fs.write_file(&backup, &mut b"old".as_slice()).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&backup)
        .unwrap();
    let mut events = Warnings::default();
    transaction::recover_stale(&mut fs, temp.path(), &mut events).unwrap();
    assert!(!events.0.is_empty());
    assert!(work.join("committed").exists());
    assert!(!work.join("staging").exists()); // cleanup made partial progress
    let next = fs.work_dir(temp.path()).unwrap();
    assert_ne!(next, work);
    drop(lock);
    transaction::recover_stale(&mut fs, temp.path(), &mut events).unwrap();
    assert!(!work.exists());
}

#[test]
fn unlocking_releases_the_folder_for_removal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("install");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("data.bin"), b"user data").unwrap();
    let mut fs = WindowsFs::default();
    fs.lock_install(&root).unwrap();
    // As RemoveAppData does, with another port.
    assert!(WindowsFs::default().remove_tree(&root).is_err());
    fs.unlock_install();
    WindowsFs::default().remove_tree(&root).unwrap();
    assert!(!root.exists());
    // The lease is gone, so dropping the port touches nothing.
    drop(fs);
}

#[test]
fn terminated_processes_have_released_their_files_on_return() {
    use nyanpasu_installer_core::{plugins::Processes, windows::WindowsProcesses};
    let temp = tempfile::tempdir().unwrap();
    let name = format!("nyanpasu-terminate-test-{}.exe", std::process::id());
    let copy = temp.path().join(&name);
    let system = std::env::var_os("SystemRoot").unwrap();
    std::fs::copy(Path::new(&system).join("System32/PING.EXE"), &copy).unwrap();
    let mut child = std::process::Command::new(&copy)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    WindowsProcesses
        .terminate(&[name], Scope::CurrentUser)
        .unwrap();
    // Exited, so its image is no longer mapped and can go at once.
    assert!(child.try_wait().unwrap().is_some());
    std::fs::remove_file(&copy).unwrap();
}
