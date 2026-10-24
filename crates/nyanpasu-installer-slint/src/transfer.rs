//! Binary units selected from total; integer arithmetic preserves u64 precision.
use crate::language::Language;

pub fn percentage(done: u64, total: u64) -> u8 {
    if done == total {
        100
    } else if total == 0 {
        0
    } else {
        ((u128::from(done) * 100 / u128::from(total)).min(99)) as u8
    }
}
fn grouped(number: u128, language: Language) -> String {
    let digits = number.to_string();
    let separator = if matches!(language, Language::Russian) {
        '\u{a0}'
    } else {
        ','
    };
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(separator);
        }
        out.push(digit);
    }
    out
}
pub fn amount(bytes: u64, reference: u64, language: Language) -> String {
    let (scale, unit) = if reference < 1024 {
        (1, "B")
    } else if reference < 1024 * 1024 {
        (1024, "KiB")
    } else if reference < 1024 * 1024 * 1024 {
        (1024 * 1024, "MiB")
    } else {
        (1024 * 1024 * 1024, "GiB")
    };
    if scale == 1 {
        return format!("{} B", grouped(bytes.into(), language));
    }
    let tenths = (u128::from(bytes) * 10 + scale / 2) / scale;
    let decimal = if matches!(language, Language::Russian) {
        ','
    } else {
        '.'
    };
    format!(
        "{}{decimal}{} {unit}",
        grouped(tenths / 10, language),
        tenths % 10
    )
}
/// Unknown totals have an amount but deliberately no percentage or total text.
pub fn amounts(
    done: u64,
    total: Option<u64>,
    language: Language,
) -> (String, Option<(u8, String)>) {
    (
        amount(done, total.unwrap_or(done), language),
        total.map(|total| (percentage(done, total), amount(total, total, language))),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use strum::IntoEnumIterator;
    #[test]
    fn every_locale_and_unit_boundary() {
        for language in Language::iter() {
            let russian = matches!(language, Language::Russian);
            let decimal = if russian { ',' } else { '.' };
            assert_eq!(amount(0, 0, language), "0 B");
            assert_eq!(
                amount(1023, 1023, language),
                if russian { "1\u{a0}023 B" } else { "1,023 B" }
            );
            // Integer bytes are grouped even if the caller explicitly selects B.
            assert_eq!(
                amount(1234567, 0, language),
                if russian {
                    "1\u{a0}234\u{a0}567 B"
                } else {
                    "1,234,567 B"
                }
            );
            for (bytes, unit) in [(1024, "KiB"), (1048576, "MiB"), (1073741824, "GiB")] {
                assert_eq!(
                    amount(bytes, bytes, language),
                    format!("1{decimal}0 {unit}")
                );
                assert_eq!(amount(0, bytes, language), format!("0{decimal}0 {unit}"));
                assert_eq!(percentage(bytes, bytes), 100);
            }
            assert_eq!(
                amount(1048575, 1048575, language),
                if russian {
                    "1\u{a0}024,0 KiB"
                } else {
                    "1,024.0 KiB"
                }
            );
            assert_eq!(
                amount(1073741823, 1073741823, language),
                if russian {
                    "1\u{a0}024,0 MiB"
                } else {
                    "1,024.0 MiB"
                }
            );
            assert_eq!(
                amount(12641894, 28089344, language),
                if russian { "12,1 MiB" } else { "12.1 MiB" }
            );
            assert_eq!(amounts(0, None, language), ("0 B".into(), None));
            assert_eq!(
                amounts(12345, None, language),
                (if russian { "12,1 KiB" } else { "12.1 KiB" }.into(), None)
            );
            assert_eq!(
                amounts(1024, Some(1024), language),
                (
                    format!("1{decimal}0 KiB"),
                    Some((100, format!("1{decimal}0 KiB")))
                )
            );
            assert_eq!(percentage(0, 0), 100);
            assert_eq!(percentage(0, 100), 0);
            assert_eq!(percentage(999, 1000), 99);
            assert_eq!(percentage(u64::MAX, u64::MAX - 1), 99);
        }
    }
}
