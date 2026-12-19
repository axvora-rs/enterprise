use super::locale::Locale;
use jiff::civil::Date;

/// Formats a date using the conventional order for `locale`.
pub fn format_date(locale: &Locale, date: Date) -> String {
    let (year, month, day) = (date.year(), date.month(), date.day());
    match locale.language() {
        "en" if locale.region() == Some("US") => format!("{month:02}/{day:02}/{year:04}"),
        "en" | "fr" | "es" | "it" | "pt" | "nl" => {
            format!("{day:02}/{month:02}/{year:04}")
        }
        "de" | "ru" | "uk" | "pl" | "cs" | "tr" => {
            format!("{day:02}.{month:02}.{year:04}")
        }
        "ja" => format!("{year:04}/{month:02}/{day:02}"),
        _ => format!("{year:04}-{month:02}-{day:02}"),
    }
}

/// Formats an integer with locale-appropriate thousands separators.
///
/// Languages without a configured separator render the plain digits.
/// Formats an integer with locale-appropriate thousands separators.
///
/// Languages without a configured separator render the plain digits.
pub fn format_number(locale: &Locale, value: i64) -> String {
    let separator = match locale.language() {
        "en" => Some(','),
        "de" | "es" | "it" | "nl" | "pt" | "ru" | "uk" | "pl" | "tr" => Some('.'),
        "fr" => Some('\u{202f}'),
        _ => None,
    };
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let Some(separator) = separator else {
        return if negative {
            format!("-{digits}")
        } else {
            digits
        };
    };
    let length = digits.len();
    let mut out = String::with_capacity(length + length / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (length - index).is_multiple_of(3) {
            out.push(separator);
        }
        out.push(digit);
    }
    if negative {
        out.insert(0, '-');
    }
    out
}
