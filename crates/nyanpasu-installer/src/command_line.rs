//! Windows argv[0] has special quoting rules: backslashes are literal, quotes
//! toggle grouping, and only unquoted whitespace ends the program token.
pub(crate) fn arguments(raw: &str) -> &str {
    let raw = raw.trim_start_matches([' ', '\t']);
    let mut quoted = false;
    for (i, c) in raw.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if matches!(c, ' ' | '\t') && !quoted {
            return raw[i..].trim_start_matches([' ', '\t']);
        }
    }
    ""
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_only_the_program_token_preserving_nsis_quotes() {
        for (raw, expected) in [
            (
                r#""C:\Program Files\安装\setup.exe" /P /ARGS "a b" "/x" /D=C:\Test dir"#,
                r#"/P /ARGS "a b" "/x" /D=C:\Test dir"#,
            ),
            (r#"C:\setup.exe /S"#, "/S"),
            ("  \"C:\\a b\\x.exe\"\t/S", "/S"),
            (r#"C:\"a b"\setup.exe /P"#, "/P"),
            (r#""C:\a b\setup.exe""#, ""),
            ("setup.exe", ""),
            ("", ""),
        ] {
            assert_eq!(arguments(raw), expected);
        }
    }
}
