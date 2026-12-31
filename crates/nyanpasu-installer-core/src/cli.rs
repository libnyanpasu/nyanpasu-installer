//! Raw Windows command-line parsing. Do not reconstruct this input from `argv`:
//! quotes distinguish application arguments such as `"/x"` from installer options.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use snafu::Snafu;

use crate::model::{Choices, Scope};

/// Presentation mode. Silent takes precedence if both NSIS switches are supplied.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, strum::EnumIter)]
pub enum UiMode {
    #[default]
    Interactive,
    Passive,
    Silent,
}

/// Parsed switches and the raw, still-quoted application command line.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Args {
    pub ui: UiMode,
    pub update: bool,
    pub relaunch: bool,
    pub no_shortcuts: bool,
    pub options: std::collections::BTreeMap<String, bool>,
    /// Explicit opt-in to configured app-data deletion during uninstall.
    pub delete_app_data: bool,
    pub app_args: String,
    pub directory: Option<PathBuf>,
    pub scope: Option<Scope>,
    pub unknown: Vec<String>,
    pub elevated: Option<Choices>,
    pub uninstall_from: Option<PathBuf>,
}

/// Invalid private continuation or a malformed directory override.
#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("Invalid /D= directory or trailing option: {value}"))]
    Directory { value: String },
    #[snafu(display("Invalid internal option: {option}"))]
    Internal { option: String },
    #[snafu(display("Cannot decode elevated continuation"))]
    Decode { source: serde_json::Error },
    #[snafu(display("Cannot encode elevated continuation"))]
    Encode { source: serde_json::Error },
}

// FileFunc.nsh recognizes all three quote delimiters, without backslash escapes.
// The design deliberately requires a space before an option delimiter; unlike
// upstream GetOptions, a slash inside an unquoted ordinary value is preserved.
fn option_starts(raw: &str) -> Vec<usize> {
    let mut quote = None;
    let mut starts = Vec::new();
    let mut previous = ' ';
    for (i, c) in raw.char_indices() {
        if matches!(c, '"' | '\'' | '`') {
            if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && (i == 0 || previous == ' ' || previous == '=') {
                quote = Some(c);
            }
        } else if quote.is_none()
            && previous == ' '
            && (c == '/' || raw[i..].starts_with("--nyanpasu-"))
        {
            starts.push(i);
        }
        previous = c;
    }
    starts
}

impl Args {
    /// Parse the command line *after* the executable name, retaining unknown options.
    pub fn parse(raw: &str) -> Result<Self, Error> {
        Self::parse_with(raw, crate::options::specs())
    }
    pub fn parse_with(
        raw: &str,
        specs: impl Iterator<Item = &'static crate::options::HookOptionSpec>,
    ) -> Result<Self, Error> {
        let specs = specs.collect::<Vec<_>>();
        let mut args = Self::default();
        let starts = option_starts(raw);
        let prefix = raw[..starts.first().copied().unwrap_or(raw.len())].trim();
        if !prefix.is_empty() {
            args.unknown.push(prefix.into());
        }
        for (n, &start) in starts.iter().enumerate() {
            let part =
                raw[start..starts.get(n + 1).copied().unwrap_or(raw.len())].trim_end_matches(' ');
            let (key, value) = part.split_once(' ').unwrap_or((part, ""));
            let value = value.trim_matches(' ');
            if part.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("/D=")) {
                let dir = &part[3..];
                if n + 1 != starts.len() || dir.is_empty() || dir.contains('"') {
                    return Err(Error::Directory { value: part.into() });
                }
                args.directory = Some(dir.into());
                continue;
            }
            let key_upper = key.to_ascii_uppercase();
            if let Some(spec) = specs
                .iter()
                .find(|s| s.enable == key_upper || s.disable == key_upper)
            {
                let on = key_upper == spec.enable;
                args.options
                    .entry(spec.id.to_owned())
                    .and_modify(|v| *v &= on)
                    .or_insert(on);
                if !value.is_empty() {
                    args.unknown.push(value.into());
                }
                continue;
            }
            match key_upper.as_str() {
                "/S" => args.ui = UiMode::Silent,
                "/P" if args.ui != UiMode::Silent => args.ui = UiMode::Passive,
                "/P" => {}
                "/UPDATE" => args.update = true,
                "/R" => args.relaunch = true,
                "/NS" => args.no_shortcuts = true,
                "/DELETEAPPDATA" => args.delete_app_data = true,
                "/CURRENTUSER" => args.scope = Some(Scope::CurrentUser),
                "/ALLUSERS" => args.scope = Some(Scope::AllUsers),
                "/ARGS" => {
                    args.app_args = value.into();
                    continue;
                }
                "--NYANPASU-ELEVATED" => {
                    if value.len() % 2 != 0 || !value.is_ascii() {
                        return Err(Error::Internal { option: key.into() });
                    }
                    let bytes = (0..value.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&value[i..i + 2], 16))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| Error::Internal { option: key.into() })?;
                    args = serde_json::from_slice(&bytes)
                        .map_err(|source| Error::Decode { source })?;
                    if args.elevated.is_none() {
                        return Err(Error::Internal { option: key.into() });
                    }
                    continue;
                }
                "--NYANPASU-UNINSTALL-FROM" => {
                    let directory = value
                        .strip_prefix('"')
                        .and_then(|v| v.strip_suffix('"'))
                        .unwrap_or(value);
                    if directory.is_empty() {
                        return Err(Error::Internal { option: key.into() });
                    }
                    args.uninstall_from = Some(directory.into());
                    continue;
                }
                _ => {
                    args.unknown.push(part.into());
                    continue;
                }
            }
            if !value.is_empty() {
                args.unknown.push(value.into());
            }
        }
        Ok(args)
    }

    /// Lossless ASCII continuation, avoiding Windows command-line quoting ambiguities.
    /// This flag never proves elevation: the session must query the OS token.
    pub fn elevated_command_line(&self, choices: &Choices) -> Result<String, Error> {
        use std::fmt::Write;
        let mut args = self.clone();
        args.elevated = Some(choices.clone());
        let bytes = serde_json::to_vec(&args).map_err(|source| Error::Encode { source })?;
        let mut out = String::from("--nyanpasu-elevated ");
        for byte in bytes {
            write!(&mut out, "{byte:02x}").expect("writing to a String");
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_options_table() {
        // FileFunc.nsh quote tracking and value termination, with the design's
        // explicit space-plus-slash boundary and lossless forwarding of quotes.
        for (raw, app_args, unknown) in [
            (r#"/P /UPDATE /R /ARGS "a b" "/x""#, r#""a b" "/x""#, vec![]),
            ("/P /R /NS /UPDATE /ARGS a b", "a b", vec![]),
            (
                r#"/ARGS "a b" "/x" /CUSTOM value /NS"#,
                r#""a b" "/x""#,
                vec!["/CUSTOM value"],
            ),
            ("/ARGS a b /x tail", "a b", vec!["/x tail"]),
            ("/aRgS 'a /b' `c /d` /ns", "'a /b' `c /d`", vec![]),
            (
                "/ARGS https://example.test/a /NS",
                "https://example.test/a",
                vec![],
            ),
            (
                "/ARGS a b trailing-installer-arg",
                "a b trailing-installer-arg",
                vec![],
            ),
            ("/ARGS O'Brien /NS", "O'Brien", vec![]),
            ("/ARGS mid`word /UPDATE", "mid`word", vec![]),
            ("/ARGS /NS", "", vec![]),
            ("/ARGS \"unclosed /NS", "\"unclosed /NS", vec![]),
        ] {
            let args = Args::parse(raw).unwrap();
            assert_eq!(args.app_args, app_args, "{raw}");
            assert_eq!(args.unknown, unknown, "{raw}");
        }
    }

    #[test]
    fn switches_directory_and_internal_copy() {
        assert!(Args::parse("/S /deleteappdata").unwrap().delete_app_data);
        assert!(!Args::parse("/S").unwrap().delete_app_data);
        let args =
            Args::parse(r"/s /p /r /update /ns /allusers /currentuser /D=C:\Test Product").unwrap();
        assert_eq!(args.ui, UiMode::Silent);
        assert!(args.update && args.relaunch && args.no_shortcuts);
        assert_eq!(args.scope, Some(Scope::CurrentUser));
        assert_eq!(args.directory, Some(r"C:\Test Product".into()));
        assert!(Args::parse("/D=x /S").is_err());
        assert!(Args::parse("/D=\"x\"").is_err());
        assert_eq!(
            Args::parse(r#"--nyanpasu-uninstall-from "C:\Test Product" /S"#)
                .unwrap()
                .uninstall_from,
            Some(r"C:\Test Product".into())
        );
        for raw in [
            "--nyanpasu-elevated x",
            "--nyanpasu-elevated ff",
            "--nyanpasu-elevated é",
            "--nyanpasu-uninstall-from",
        ] {
            assert!(Args::parse(raw).is_err());
        }
    }

    #[test]
    fn elevated_round_trip_preserves_every_choice() {
        let args =
            Args::parse(r#"/P /UPDATE /R /DELETEAPPDATA /ARGS "a b" "/x" /CUSTOM foo"#).unwrap();
        let choices = Choices {
            scope: Scope::AllUsers,
            directory: "C:/測試 dir/".into(),
            maintenance: crate::model::Maintenance::UninstallFirst,
            options: crate::options::defaults(&args, false, None),
            remove_data: true,
            launch_after: true,
            language: "zh_TW".into(),
        };
        let parsed = Args::parse(&args.elevated_command_line(&choices).unwrap()).unwrap();
        assert_eq!(
            parsed,
            Args {
                elevated: Some(choices),
                ..args
            }
        );
    }
}
