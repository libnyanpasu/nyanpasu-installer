use super::*;
pub(super) fn key(hive: Hive) -> &'static str {
    if hive == Hive::CurrentUser {
        "Environment"
    } else {
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
    }
}
fn decode(v: Option<&Value>) -> io::Result<String> {
    match v {
        None => Ok(String::new()),
        Some(Value::String(s)) if !s.contains('\0') => Ok(s.clone()),
        Some(Value::Raw { kind: 2, bytes }) if bytes.len().is_multiple_of(2) => {
            let units = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>();
            let text = String::from_utf16(&units).map_err(io::Error::other)?;
            let text = text.trim_end_matches('\0');
            if !text.contains('\0') {
                return Ok(text.into());
            }
            Err(io::Error::other("embedded NUL in PATH"))
        }
        _ => Err(io::Error::other("unsupported PATH value")),
    }
}
fn encode(text: &str) -> io::Result<Value> {
    if text.encode_utf16().count() >= 32767 {
        return Err(io::Error::other("PATH exceeds 32767 UTF-16 code units"));
    }
    Ok(Value::Raw {
        kind: 2,
        bytes: text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect(),
    })
}
fn normalize(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
struct PathValue {
    name: String,
    raw: Option<Value>,
    text: String,
}
impl PathValue {
    fn read(r: &mut dyn Registry, hive: Hive) -> io::Result<Self> {
        let value = r
            .read_key(hive, key(hive))?
            .unwrap_or_default()
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Path"));
        let (name, raw) = value
            .map(|(n, v)| (n, Some(v)))
            .unwrap_or(("Path".into(), None));
        Ok(Self {
            name,
            text: decode(raw.as_ref())?,
            raw,
        })
    }
    fn contains(&self, dir: &str) -> bool {
        self.text.split(';').any(|e| normalize(e) == normalize(dir))
    }
    fn change(&self, dir: &str, add: bool, all: bool) -> io::Result<Option<Value>> {
        if dir.contains([';', '\0', '%']) || normalize(dir).is_empty() {
            return Err(io::Error::other("directory is not a literal PATH entry"));
        }
        let mut parts = self.text.split(';').collect::<Vec<_>>();
        if add {
            while parts.last().is_some_and(|s| s.trim().is_empty()) {
                parts.pop();
            }
            parts.push(dir);
        } else if all {
            parts.retain(|p| normalize(p) != normalize(dir))
        } else if let Some(index) = parts.iter().rposition(|p| normalize(p) == normalize(dir)) {
            parts.remove(index);
        }
        if parts.iter().all(|s| s.trim().is_empty()) {
            Ok(None)
        } else {
            let text = parts.join(";");
            let encoded = encode(&text)?;
            Ok(Some(if matches!(self.raw, Some(Value::String(_))) {
                Value::String(text)
            } else {
                encoded
            }))
        }
    }
}
pub(crate) fn remove_user_path(r: &mut dyn Registry, dir: &str) -> io::Result<()> {
    let hive = Hive::CurrentUser;
    let value = PathValue::read(r, hive)?;
    if value.contains(dir) {
        compare_write(
            r,
            Change {
                hive,
                path: key(hive),
                name: &value.name,
                expected: value.raw.as_ref(),
                new: value.change(dir, false, true)?.as_ref(),
                intent: None,
            },
            false,
        )?;
    }
    Ok(())
}
pub(super) struct CliPathHook;
impl Hook for CliPathHook {
    fn name(&self) -> &'static str {
        "CliPath"
    }
    fn options(&self) -> &'static [HookOptionSpec] {
        &[HookOptionSpec {
            id: options::PATH,
            enable: "/ADD_TO_PATH",
            disable: "/NO_ADD_TO_PATH",
            interactive: true,
            unattended: false,
            shortcut: false,
        }]
    }
    fn probe_defaults(
        &self,
        old: &ExistingInstall,
        _: &Manifest,
        probe: &mut crate::engine::Probe<'_>,
        options: &mut options::Options,
    ) -> io::Result<()> {
        if let Some(v) = options.get_mut(options::PATH)
            && v.preserve
        {
            v.checked = PathValue::read(probe.registry, old.scope.into())?
                .contains(&old.directory.to_string_lossy());
        }
        Ok(())
    }
    fn apply(
        &self,
        plan: &Plan,
        cx: &mut Context<'_>,
        journal: &mut HookJournal,
    ) -> Result<(), Error> {
        if !plan.manifest.plugins.cli_path {
            return Ok(());
        }
        let hive = plan.choices.scope.into();
        let path = key(hive);
        let dir = plan.choices.directory.to_string_lossy();
        let value = PathValue::read(cx.registry, hive).map_err(reg(hive, path))?;
        let present = value.contains(&dir);
        let uninstall = uninstall_key(&plan.manifest.product);
        let legacy = cx
            .registry
            .read_key(hive, &uninstall)
            .map_err(reg(hive, &uninstall))?
            .and_then(|k| match field(&k, "CliInPath") {
                Some(Value::Dword(v)) => Some(*v != 0),
                Some(Value::String(s)) => Some(s == "1"),
                _ => None,
            });
        let state = plan.choices.options.get(options::PATH);
        let removing = plan.mode == crate::engine::Mode::Uninstall;
        let owned = present
            && (journal.receipts.path_owned
                || (legacy == Some(true)
                    && matches!(
                        plan.existing.as_ref().map(|e| &e.kind),
                        Some(InstallKind::Nsis)
                    )));
        journal.receipts.path_owned = owned;
        journal.receipts.path_observed = present;
        if !removing && state.is_none_or(|v| v.preserve) {
            journal.receipts.cli_in_path =
                legacy.or(journal.receipts.cli_in_path).or(Some(present));
            return Ok(());
        }
        let add = !removing && state.is_some_and(|v| v.checked);
        journal.receipts.cli_in_path = Some(add);
        if add == present || (!add && !owned && !removing) {
            return Ok(());
        }
        let new = value.change(&dir, add, removing).map_err(reg(hive, path))?;
        let changed = journal.value(cx.registry, hive, path, &value.name, value.raw, new)?;
        journal.receipts.path_owned = add && changed == Mutation::Written;
        journal.receipts.path_observed = add;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expandable_path_roundtrip_and_bounds() {
        let text = r#"%USERPROFILE%\工具;"C:\Apps\Bin\";D:\Other"#;
        let v = PathValue {
            name: "Path".into(),
            raw: None,
            text: text.into(),
        };
        assert!(v.contains("c:/apps/bin"));
        assert_eq!(
            decode(v.change("c:/apps/bin", false, true).unwrap().as_ref()).unwrap(),
            r"%USERPROFILE%\工具;D:\Other"
        );
        assert!(encode(&"x".repeat(32767)).is_err());
        assert!(encode(&"🚀".repeat(16384)).is_err());
    }

    #[test]
    fn preserve_sz_trim_separators_and_remove_empty_path() {
        let v = PathValue {
            name: "PATH".into(),
            raw: Some(Value::String("a;;".into())),
            text: "a;;".into(),
        };
        assert_eq!(
            v.change("b", true, false).unwrap(),
            Some(Value::String("a;b".into()))
        );
        assert_eq!(v.change("a", false, true).unwrap(), None);
        assert!(encode(&"x".repeat(32766)).is_ok());
    }
}
