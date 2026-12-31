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
    let expandable = Value::Raw {
        kind: 2,
        bytes: "%USERPROFILE%\\測試\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
    };
    registry
        .set_value(Hive::CurrentUser, &path, "Path", &expandable)
        .unwrap();
    assert_eq!(
        registry
            .read_key(Hive::CurrentUser, &path)
            .unwrap()
            .unwrap()["Path"],
        expandable
    );
    use nyanpasu_installer_core::detect::{Change, Mutation};
    let log = format!(r"{path}\Journal");
    let intent = Value::Raw {
        kind: 3,
        bytes: vec![1, 2, 3],
    };
    let next = Value::String("updated".into());
    let change = || Change {
        hive: Hive::CurrentUser,
        path: &path,
        name: "pAtH",
        expected: Some(&expandable),
        new: Some(&next),
        intent: Some((&log, &intent)),
    };
    assert_eq!(registry.compare_write(change()).unwrap(), Mutation::Written);
    assert_eq!(
        registry.read_key(Hive::CurrentUser, &log).unwrap().unwrap()["Undo"],
        intent
    );
    registry.remove_tree(Hive::CurrentUser, &log).unwrap();
    assert_eq!(
        registry.compare_write(change()).unwrap(),
        Mutation::Unchanged
    );
    assert!(
        registry
            .read_key(Hive::CurrentUser, &log)
            .unwrap()
            .is_none()
    );
    registry
        .set_value(
            Hive::CurrentUser,
            &path,
            "Path",
            &Value::String("concurrent".into()),
        )
        .unwrap();
    assert_eq!(
        registry.compare_write(change()).unwrap(),
        Mutation::Conflict
    );
    assert!(
        registry
            .read_key(Hive::CurrentUser, &log)
            .unwrap()
            .is_none()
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
    let mut processes = WindowsProcesses::default();
    let elsewhere = tempfile::tempdir().unwrap();
    processes.select_instance(elsewhere.path());
    processes
        .terminate(std::slice::from_ref(&name), Scope::CurrentUser)
        .unwrap();
    assert!(child.try_wait().unwrap().is_none());
    processes.select_instance(temp.path());
    processes.terminate(&[name], Scope::CurrentUser).unwrap();
    // Exited, so its image is no longer mapped and can go at once.
    assert!(child.try_wait().unwrap().is_some());
    std::fs::remove_file(&copy).unwrap();
}

#[test]
fn preserved_process_survives_same_volume_swap_and_rollback() {
    use nyanpasu_installer_core::{plugins::Processes, windows::WindowsProcesses};
    let dir = tempfile::tempdir().unwrap();
    let name = format!("nyanpasu-cli-test-{}.exe", std::process::id());
    let target = dir.path().join(&name);
    let system = std::env::var_os("SystemRoot").unwrap();
    std::fs::copy(Path::new(&system).join("System32/PING.EXE"), &target).unwrap();
    let mut child = std::process::Command::new(&target)
        .args(["-n", "20", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut processes = WindowsProcesses::default();
    processes.preserve_running(&[name.to_uppercase()]);
    let mut fs = WindowsFs::default();
    let work = fs.work_dir(dir.path()).unwrap();
    let backup = work.join("old.exe");
    let staged = work.join("staged.exe");
    std::fs::write(&staged, b"new image").unwrap();
    assert!(
        processes
            .locking(dir.path(), Scope::CurrentUser)
            .unwrap()
            .is_empty()
    );
    fs.rename(&target, &backup).unwrap();
    fs.rename(&staged, &target).unwrap();
    assert!(child.try_wait().unwrap().is_none());
    assert_eq!(std::fs::read(&target).unwrap(), b"new image");
    fs.remove_file(&target).unwrap();
    fs.rename(&backup, &target).unwrap();
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn product_mutex_serializes_different_directories() {
    let temp = tempfile::tempdir().unwrap();
    let id = temp.path().to_string_lossy().into_owned();
    let guard = WindowsRegistry.product_guard(&id).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| assert!(WindowsRegistry.product_guard(&id).is_err()))
            .join()
            .unwrap()
    });
    drop(guard);
    assert!(WindowsRegistry.product_guard(&id).is_ok());
}

#[test]
fn delayed_cli_cleanup_only_removes_the_committed_backup() {
    use std::{
        fs,
        os::windows::fs::OpenOptionsExt,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir().unwrap();
    let mut adapter = WindowsFs::default();
    let work = adapter.work_dir(temp.path()).unwrap();
    let backup = work.join("backup");
    fs::create_dir(&backup).unwrap();
    let cli = backup.join("sample-cli.exe");
    fs::write(&cli, b"locked test fixture").unwrap();
    fs::write(work.join("committed"), b"committed").unwrap();
    fs::write(work.join("journal.json"), b"{}").unwrap();
    let keep = temp.path().join("keep.txt");
    fs::write(&keep, b"unrecorded").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&cli)
        .unwrap();
    nyanpasu_installer_core::transaction::defer_committed(
        &mut adapter,
        temp.path(),
        &["sample-cli.exe".into()],
    )
    .unwrap();
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(25);
    while work.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100))
    }
    assert!(!work.exists());
    assert!(keep.exists());
}
