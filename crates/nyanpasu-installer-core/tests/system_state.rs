//! Decision tests use only memory; never invoke WinINet on the host.
use nyanpasu_installer_core::{
    detect::{Hive, Key, Registry, Value},
    system_state::*,
};
use nyanpasu_installer_format::manifest::{DirPointer, SystemProxyOptions};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
#[derive(Default)]
struct Fake {
    canonical: BTreeMap<PathBuf, PathBuf>,
    keys: BTreeMap<(Hive, String), Key>,
    proxy: ProxyState,
    flags: Vec<u32>,
    dirs: Vec<String>,
    ownership: Option<Ownership>,
    service: bool,
    paths: bool,
    services_removed: Vec<String>,
}
impl Registry for Fake {
    fn read_key(&mut self, hive: Hive, path: &str) -> io::Result<Option<Key>> {
        Ok(self.keys.get(&(hive, path.into())).cloned())
    }
    fn write_key(&mut self, hive: Hive, path: &str, key: Option<&Key>) -> io::Result<()> {
        if let Some(key) = key {
            self.keys.insert((hive, path.into()), key.clone());
        } else {
            self.keys.remove(&(hive, path.into()));
        }
        Ok(())
    }
    fn remove_value(&mut self, hive: Hive, path: &str, name: &str) -> io::Result<()> {
        if let Some(key) = self.keys.get_mut(&(hive, path.into())) {
            key.remove(name);
        }
        Ok(())
    }
    fn remove_tree(&mut self, hive: Hive, path: &str) -> io::Result<()> {
        self.keys
            .retain(|(h, p), _| *h != hive || !(p == path || p.starts_with(&format!(r"{path}\"))));
        Ok(())
    }
}
impl State for Fake {
    fn data_root(&mut self, _: &str) -> io::Result<PathBuf> {
        Ok("C:/Users/Example/data".into())
    }
    fn install_vc_runtime(&mut self, _: &Path) -> io::Result<i32> {
        unreachable!()
    }
    fn canonicalize(&mut self, path: &Path) -> io::Result<PathBuf> {
        self.canonical
            .get(path)
            .cloned()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
    fn exists(&mut self, _: &Path) -> io::Result<bool> {
        Ok(self.paths)
    }
    fn service_ownership(&mut self, _: &Task) -> io::Result<Ownership> {
        Ok(self.ownership.unwrap_or(Ownership::Exclusive))
    }
    fn service_exists(&mut self, _: &str) -> io::Result<bool> {
        Ok(self.service)
    }
    fn remove_service(&mut self, name: &str, _: &Path, _: &Path) -> io::Result<String> {
        self.services_removed.push(name.into());
        Ok("removed".into())
    }
    fn proxy(&mut self) -> io::Result<ProxyState> {
        Ok(self.proxy.clone())
    }
    fn set_proxy_flags(&mut self, flags: u32) -> io::Result<()> {
        self.flags.push(flags);
        Ok(())
    }
    fn remove_data(&mut self, template: &str) -> io::Result<()> {
        self.dirs.push(template.into());
        Ok(())
    }
}
#[test]
fn proxy_ownership_flags_pac_and_mixed_protocols() {
    let options = SystemProxyOptions {
        servers: vec!["127.0.0.1:7890".into(), "127.0.0.1:*".into()],
        pac_url_prefixes: vec!["https://owned.example/pac/".into()],
    };
    for (server, flags, url, expected) in [
        ("127.0.0.1:7890", PROXY | DIRECT, "", Some(DIRECT)),
        ("127.0.0.1:45213", PROXY | AUTO_DETECT, "", None),
        ("10.0.0.1:3128", PROXY, "", None),
        ("127.0.0.1:abc", PROXY, "", None),
        ("127.0.0.1:0", PROXY, "", None),
        (
            "http=127.0.0.1:7890;https=127.0.0.1:7890",
            PROXY,
            "",
            Some(DIRECT),
        ),
        ("http=127.0.0.1:7890;https=10.0.0.1:3128", PROXY, "", None),
        (
            "",
            PAC | DIRECT | AUTO_DETECT,
            "https://owned.example/pac/1",
            Some(DIRECT | AUTO_DETECT),
        ),
        ("", PAC, "https://foreign.example/pac", None),
        (
            "127.0.0.1:7890",
            PAC | PROXY,
            "https://foreign.example/pac",
            None,
        ),
        ("127.0.0.1:7890", DIRECT, "", None),
    ] {
        let mut fake = Fake {
            proxy: ProxyState {
                flags,
                server: server.into(),
                pac_url: url.into(),
            },
            ..Default::default()
        };
        execute(&Task::ResetProxy(options.clone()), &mut fake).unwrap();
        assert_eq!(
            fake.flags,
            expected.into_iter().collect::<Vec<_>>(),
            "{server} {url}"
        );
    }
    assert_eq!(
        reset_flags(
            &ProxyState {
                flags: PAC,
                pac_url: "https://owned.example/pac/1".into(),
                ..Default::default()
            },
            &SystemProxyOptions::default()
        ),
        None
    );
}
#[test]
fn protocols_are_owned_by_exact_executable_not_identifier_and_rechecked() {
    for hive in [Hive::CurrentUser, Hive::LocalMachine] {
        for (command, id, owned) in [
            (r#""C:\Apps\Test.exe" "%1""#, "foreign", true),
            (r#""c:\apps\TEST.exe" "%1""#, "foreign", true),
            (r#""C:\Other\Test.exe" "%1""#, "foreign", false),
            (r#""C:\Apps\Test.exe.other" "%1""#, "foreign", false),
            (r#""C:\Other\Test.exe" "%1""#, "URL:test.app", false),
        ] {
            let mut fake = Fake::default();
            let key = r"Software\Classes\test";
            fake.keys.insert(
                (hive, key.into()),
                [("".into(), Value::String(id.into()))].into(),
            );
            fake.keys.insert(
                (hive, format!(r"{key}\shell\open\command")),
                [("".into(), Value::String(command.into()))].into(),
            );
            let task = Task::RemoveProtocol {
                hive,
                key: key.into(),
                executable: r"C:\Apps\Test.exe".into(),
                identifier: "test.app".into(),
            };
            assert_eq!(pending(&task, &mut fake).unwrap(), owned);
            execute(&task, &mut fake).unwrap();
            assert_eq!(!fake.keys.contains_key(&(hive, key.into())), owned);
        }
    }
}
#[test]
fn batch_detects_service_without_executable_and_autostart_pairs() {
    let task = Task::RemoveService {
        owner: ServiceOwner {
            directory: "test".into(),
            sid: "S-1".into(),
            arp: "test".into(),
            scope: Default::default(),
        },
        name: "test-service".into(),
        executable: "missing.exe".into(),
        data_dir: "data".into(),
    };
    let mut residue = Fake {
        paths: true,
        ownership: Some(Ownership::Unknown),
        ..Fake::default()
    };
    assert!(execute(&task, &mut residue).is_err());
    assert!(residue.services_removed.is_empty());
    residue.paths = false;
    assert!(execute(&task, &mut residue).is_ok());
    for (service, paths) in [(false, false), (true, false), (false, true)] {
        let mut fake = Fake {
            service,
            paths,
            ..Default::default()
        };
        assert_eq!(pending(&task, &mut fake).unwrap(), service || paths);
    }
    let machine = integration_tasks(Some("Test"), &[], Path::new("test.exe"), "id", true);
    let user = integration_tasks(Some("Test"), &[], Path::new("test.exe"), "id", false);
    assert_eq!(machine.len() + user.len(), 3);
    assert!(machine.iter().all(Task::privileged));
    assert!(user.iter().all(|t| !t.privileged()));
    let mut fake = Fake::default();
    for t in machine.iter().chain(&user) {
        if let Task::RemoveAutorun { hive, value, .. } = t {
            fake.keys.insert(
                (*hive, RUN.into()),
                [
                    (value.clone(), Value::String("other.exe".into())),
                    ("foreign".into(), Value::String("keep".into())),
                ]
                .into(),
            );
            assert!(!pending(t, &mut fake).unwrap());
            fake.keys
                .get_mut(&(*hive, RUN.into()))
                .unwrap()
                .insert(value.clone(), Value::String("test.exe".into()));
        }
        assert!(pending(t, &mut fake).unwrap());
        execute(t, &mut fake).unwrap();
        assert!(!pending(t, &mut fake).unwrap());
    }
    assert!(fake.keys.values().all(|k| k.contains_key("foreign")));
}
#[test]
fn custom_data_pointer_target_is_never_recursively_deleted() {
    let mut fake = Fake::default();
    fake.keys.insert(
        (Hive::CurrentUser, "Software/Test".into()),
        [("AppDir".into(), Value::String("C:/Users/important".into()))].into(),
    );
    let result = execute(
        &Task::RemoveUserData {
            installation: "C:/Programs/App".into(),
            dirs: vec!["{AppData}/Test".into()],
            pointer: Some(DirPointer {
                key: "Software/Test".into(),
                value: "AppDir".into(),
            }),
            preferences: "Software/Publisher/Test".into(),
        },
        &mut fake,
    )
    .unwrap();
    assert!(result.contains("C:/Users/important"));
    assert_eq!(fake.dirs, ["{AppData}/Test"]);
    assert!(fake.keys.values().all(|k| !k.contains_key("AppDir")));
}
#[test]
fn user_and_machine_contexts_choose_correct_dispatch() {
    assert_eq!(dispatch(TaskContext::User, false, false), Dispatch::Local);
    assert_eq!(dispatch(TaskContext::User, true, true), Dispatch::Unelevate);
    assert_eq!(dispatch(TaskContext::User, true, false), Dispatch::Local);
    assert_eq!(
        dispatch(TaskContext::Elevated, false, true),
        Dispatch::Elevate
    );
    assert_eq!(dispatch(TaskContext::Elevated, true, true), Dispatch::Local);
}

#[test]
fn protocol_paths_resolve_aliases_and_fall_back_only_on_resolution_failure() {
    let long = r"C:\Users\Runner Account\Apps\Test.exe";
    let spelling = "c:/users/runner account/apps/test.exe";
    let short = r"C:\Users\RUNNER~1\Apps\TEST~1.EXE";
    let other = r"C:\Other\Test.exe";
    for (target, executable, resolved_target, resolved_exe, owned) in [
        (short, long, Some(long), Some(long), true),
        (long, short, Some(long), Some(long), true),
        (other, long, Some(other), Some(long), false),
        (short, long, None, Some(long), false),
        (short, long, Some(long), None, false),
        (short, long, None, None, false),
        (spelling, long, None, Some(long), true),
        (spelling, long, Some(long), None, true),
        (long, long, None, None, true),
    ] {
        let mut fake = Fake::default();
        for (path, canonical) in [(target, resolved_target), (executable, resolved_exe)] {
            if let Some(canonical) = canonical {
                fake.canonical.insert(path.into(), canonical.into());
            }
        }
        let key = r"Software\Classes\test";
        fake.keys
            .insert((Hive::CurrentUser, key.into()), Key::new());
        fake.keys.insert(
            (Hive::CurrentUser, format!(r"{key}\shell\open\command")),
            [("".into(), Value::String(format!("\"{target}\" \"%1\"")))].into(),
        );
        assert_eq!(
            protocol_owned(
                &mut fake,
                Hive::CurrentUser,
                key,
                Path::new(executable),
                "test.app"
            )
            .unwrap(),
            owned,
            "{target} / {executable}"
        );
        if owned {
            execute(
                &Task::RemoveProtocol {
                    hive: Hive::CurrentUser,
                    key: key.into(),
                    executable: executable.into(),
                    identifier: "test.app".into(),
                },
                &mut fake,
            )
            .unwrap();
            assert!(fake.keys.is_empty());
        }
    }
}

#[test]
fn service_requires_an_exclusive_sid_and_matching_scm_app_dir() {
    let owner = ServiceOwner {
        directory: r"C:\Program Files\Example".into(),
        sid: "S-1-2".into(),
        arp: "test".into(),
        scope: Default::default(),
    };
    let exe = Path::new(r"C:\ProgramData\svc.exe");
    let spaced = ServiceOwner {
        directory: r"C:\Program -- Files\Example".into(),
        ..owner.clone()
    };
    assert_eq!(
        service_owner(
            r#"C:\ProgramData\svc.exe server --nyanpasu-app-dir="C:\Program -- Files\Example" --service"#,
            exe,
            &spaced,
            "S-1-2"
        ),
        Ownership::Exclusive
    );
    for cmd in [
        r#"C:\ProgramData\svc.exe server --nyanpasu-app-dir "C:\Program Files\Example" --service"#,
        r#""\\?\C:\ProgramData\svc.exe" server --nyanpasu-app-dir C:\Program Files\Example --service"#,
    ] {
        assert_eq!(
            service_owner(cmd, exe, &owner, "S-1-2"),
            Ownership::Exclusive
        );
        assert_eq!(
            service_owner(cmd, exe, &owner, "S-1-2\nS-1-3"),
            Ownership::Shared
        );
        assert_eq!(service_owner(cmd, exe, &owner, ""), Ownership::Unknown);
        assert_eq!(
            service_owner(&cmd.replace("Example", "Other"), exe, &owner, "S-1-2"),
            Ownership::Foreign
        );
    }
}

#[test]
fn overlapping_app_dir_preserves_pointer_and_default_tree() {
    let mut fake = Fake::default();
    let key = (Hive::CurrentUser, "Software/Test".into());
    fake.keys.insert(
        key.clone(),
        [(
            "appDIR".into(),
            Value::String("C:/Users/Example/Data/relocated".into()),
        )]
        .into(),
    );
    let result = execute(
        &Task::RemoveUserData {
            installation: "C:/Programs/App".into(),
            dirs: vec!["{AppData}/Test".into()],
            pointer: Some(DirPointer {
                key: key.1.clone(),
                value: "AppDir".into(),
            }),
            preferences: "Software/Test".into(),
        },
        &mut fake,
    )
    .unwrap();
    assert!(result.starts_with("preserved:"));
    assert!(fake.dirs.is_empty());
    assert!(fake.keys[&key].contains_key("appDIR"));
}
