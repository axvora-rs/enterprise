//! Locale negotiation, message catalogs, pluralization, and formatting.
//!
//! Locales are the subset of BCP 47 needed by most applications: a lowercase
//! language and an optional region (`en`, `en-US`, `pt-BR`). Scripts and
//! variants are not modelled. Catalogs fall back from the requested locale to a
//! configured default locale, and plural forms follow the CLDR categories for
//! the languages implemented here.
//!
//! Formatting helpers are intentionally small. They cover dates and integers,
//! not the full ICU surface.

use std::collections::BTreeMap;
use std::str::FromStr;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A language with an optional region.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Locale {
    language: String,
    region: Option<String>,
}

impl Locale {
    /// Builds a locale from a language tag and optional region.
    pub fn new(language: &str, region: Option<&str>) -> Result<Self, I18nError> {
        let language = language.trim().to_ascii_lowercase();
        if !(2..=3).contains(&language.len())
            || !language
                .chars()
                .all(|character| character.is_ascii_alphabetic())
        {
            return Err(I18nError::InvalidLocale(language));
        }
        let region = match region {
            None => None,
            Some(region) => {
                let region = region.trim().to_ascii_uppercase();
                let valid_alpha = region.len() == 2
                    && region
                        .chars()
                        .all(|character| character.is_ascii_alphabetic());
                let valid_numeric =
                    region.len() == 3 && region.chars().all(|character| character.is_ascii_digit());
                if !valid_alpha && !valid_numeric {
                    return Err(I18nError::InvalidLocale(region));
                }
                Some(region)
            }
        };
        Ok(Self { language, region })
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn region(&self) -> Option<&str> {
        self.region.as_deref()
    }

    /// Base language tag without region, useful for catalog fallback.
    pub fn language_only(&self) -> Locale {
        Locale {
            language: self.language.clone(),
            region: None,
        }
    }
}

impl FromStr for Locale {
    type Err = I18nError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let normalized = value.trim().replace('_', "-");
        if normalized.is_empty() {
            return Err(I18nError::InvalidLocale(value.to_owned()));
        }
        let mut parts = normalized.split('-');
        let language = parts
            .next()
            .ok_or_else(|| I18nError::InvalidLocale(value.to_owned()))?;
        let region = parts.next();
        if parts.next().is_some() {
            return Err(I18nError::InvalidLocale(value.to_owned()));
        }
        Locale::new(language, region)
    }
}

/// CLDR plural categories.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PluralCategory {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl PluralCategory {
    /// Catalog key suffix for this category.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

/// Selects the plural category for `count` in `locale`.
///
/// Languages without implemented specific rules fall back to the common
/// `1 -> One` / everything else -> `Other` pattern.
pub fn plural_category(locale: &Locale, count: i64) -> PluralCategory {
    let count = count.unsigned_abs();
    match locale.language() {
        "en" | "de" | "nl" | "sv" | "da" | "nb" | "no" | "fi" | "et" => {
            if count == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
        "fr" => {
            if count <= 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
        "ru" | "uk" => {
            let modulo_100 = count % 100;
            let modulo_10 = count % 10;
            if modulo_10 == 1 && modulo_100 != 11 {
                PluralCategory::One
            } else if (2..=4).contains(&modulo_10) && !(12..=14).contains(&modulo_100) {
                PluralCategory::Few
            } else if modulo_10 == 0
                || (5..=9).contains(&modulo_10)
                || (11..=14).contains(&modulo_100)
            {
                PluralCategory::Many
            } else {
                PluralCategory::Other
            }
        }
        "ar" => {
            let modulo_100 = count % 100;
            match modulo_100 {
                0 => PluralCategory::Zero,
                1 => PluralCategory::One,
                2 => PluralCategory::Two,
                3..=10 => PluralCategory::Few,
                11..=99 => PluralCategory::Many,
                _ => PluralCategory::Other,
            }
        }
        "ja" | "zh" | "ko" | "th" | "vi" | "id" => PluralCategory::Other,
        _ => {
            if count == 1 {
                PluralCategory::One
            } else {
                PluralCategory::Other
            }
        }
    }
}

/// The best supported locale for an `Accept-Language` header.
///
/// Ranges are ordered by descending quality and then by their position in the
/// header. `*` matches the first supported locale. Returns `None` when nothing
/// is acceptable.
pub fn negotiate(header: &str, supported: &[Locale]) -> Option<Locale> {
    if supported.is_empty() {
        return None;
    }
    let mut ranges: Vec<(usize, f32, Option<Locale>)> = Vec::new();
    for (order, part) in header.split(',').enumerate() {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let mut segments = part.split(';');
        let tag = segments.next().unwrap_or_default().trim();
        let mut quality = 1.0f32;
        for parameter in segments {
            let parameter = parameter.trim();
            if let Some(raw) = parameter.strip_prefix("q=") {
                quality = raw.parse::<f32>().unwrap_or(0.0);
            }
        }
        if quality <= 0.0 {
            continue;
        }
        if tag == "*" {
            ranges.push((order, quality, None));
        } else if let Ok(locale) = tag.parse::<Locale>() {
            ranges.push((order, quality, Some(locale)));
        }
    }
    ranges.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    for (_, _, locale) in ranges {
        match locale {
            None => return supported.first().cloned(),
            Some(requested) => {
                if let Some(matched) = best_match(&requested, supported) {
                    return Some(matched.clone());
                }
            }
        }
    }
    None
}

fn best_match<'a>(requested: &Locale, supported: &'a [Locale]) -> Option<&'a Locale> {
    if let Some(exact) = supported.iter().find(|candidate| *candidate == requested) {
        return Some(exact);
    }
    let same_language: Vec<&Locale> = supported
        .iter()
        .filter(|candidate| candidate.language == requested.language)
        .collect();
    same_language
        .iter()
        .copied()
        .find(|candidate| candidate.region.is_none())
        .or_else(|| same_language.first().copied())
}

/// Message catalog keyed by locale and message key.
#[derive(Clone, Debug)]
pub struct Catalog {
    default_locale: Locale,
    messages: BTreeMap<Locale, BTreeMap<String, String>>,
}

impl Catalog {
    pub fn new(default_locale: Locale) -> Self {
        Self {
            default_locale,
            messages: BTreeMap::new(),
        }
    }

    pub fn default_locale(&self) -> &Locale {
        &self.default_locale
    }

    pub fn insert(&mut self, locale: Locale, key: impl Into<String>, message: impl Into<String>) {
        self.messages
            .entry(locale)
            .or_default()
            .insert(key.into(), message.into());
    }

    pub fn has_locale(&self, locale: &Locale) -> bool {
        self.messages.contains_key(locale)
    }

    fn lookup(&self, locale: &Locale, key: &str) -> Option<&str> {
        self.messages
            .get(locale)
            .and_then(|messages| messages.get(key))
            .map(String::as_str)
    }

    fn lookup_with_fallback(&self, locale: &Locale, key: &str) -> Option<&str> {
        self.lookup(locale, key)
            .or_else(|| self.lookup(&locale.language_only(), key))
            .or_else(|| self.lookup(&self.default_locale, key))
    }

    /// Translates `key` in `locale`, substituting `{name}` placeholders.
    ///
    /// Falls back to the language-only locale and then the default locale. A
    /// missing key or placeholder is an error rather than a silent empty value.
    pub fn translate(
        &self,
        locale: &Locale,
        key: &str,
        values: &BTreeMap<String, String>,
    ) -> Result<String, I18nError> {
        let template = self
            .lookup_with_fallback(locale, key)
            .ok_or_else(|| I18nError::MissingKey(key.to_owned()))?;
        interpolate(template, values)
    }

    /// Translates a plural message stored as `"{key}.{category}"`.
    ///
    /// The `count` is inserted into `values` as `count` after the caller's
    /// values, so an explicit `count` supplied by the caller is overridden by
    /// the actual count. Falls back to `"{key}.other"` when the selected form
    /// is absent.
    pub fn translate_plural(
        &self,
        locale: &Locale,
        key: &str,
        count: i64,
        values: &BTreeMap<String, String>,
    ) -> Result<String, I18nError> {
        let category = plural_category(locale, count);
        let specific = format!("{key}.{}", category.suffix());
        let other = format!("{key}.other");
        let template = self
            .lookup_with_fallback(locale, &specific)
            .or_else(|| self.lookup_with_fallback(locale, &other))
            .ok_or_else(|| I18nError::MissingKey(specific.clone()))?;
        let mut values = values.clone();
        values.insert("count".to_owned(), count.to_string());
        interpolate(template, &values)
    }
}

fn interpolate(template: &str, values: &BTreeMap<String, String>) -> Result<String, I18nError> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let name = after[..end].trim();
        let Some(value) = values.get(name) else {
            return Err(I18nError::MissingArgument(name.to_owned()));
        };
        out.push_str(value);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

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

/// Localization failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum I18nError {
    #[error("invalid locale `{0}`")]
    InvalidLocale(String),
    #[error("message key `{0}` does not exist")]
    MissingKey(String),
    #[error("message placeholder `{{{0}}}` has no value")]
    MissingArgument(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(value: &str) -> Locale {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn parses_and_normalizes_locales() {
        let parsed = locale("en_us");
        assert_eq!(parsed.language(), "en");
        assert_eq!(parsed.region(), Some("US"));
        assert_eq!(locale("EN-us"), parsed);
        assert_eq!(locale("de").region(), None);
        assert_eq!(
            "en-US-extra".parse::<Locale>(),
            Err(I18nError::InvalidLocale("en-US-extra".to_owned()))
        );
        assert!("english".parse::<Locale>().is_err());
    }

    #[test]
    fn negotiates_by_quality_then_order() {
        let supported = [locale("en"), locale("de"), locale("fr")];
        assert_eq!(
            negotiate("fr;q=0.4, de;q=0.9, en;q=0.8", &supported),
            Some(locale("de"))
        );
        assert_eq!(
            negotiate("de;q=0.2, fr;q=0.2", &supported),
            Some(locale("de"))
        );
        assert_eq!(negotiate("de;q=0", &supported), None);
    }

    #[test]
    fn negotiation_falls_back_to_language_and_wildcard() {
        let supported = [locale("en-GB"), locale("de")];
        assert_eq!(negotiate("en-US", &supported), Some(locale("en-GB")));
        assert_eq!(negotiate("*", &supported), Some(locale("en-GB")));
        assert_eq!(negotiate("ja", &supported), None);
        assert_eq!(negotiate("en", &[]), None);
    }

    #[test]
    fn plural_categories_follow_language_rules() {
        let en = locale("en");
        assert_eq!(plural_category(&en, 1), PluralCategory::One);
        assert_eq!(plural_category(&en, 0), PluralCategory::Other);

        let fr = locale("fr");
        assert_eq!(plural_category(&fr, 0), PluralCategory::One);
        assert_eq!(plural_category(&fr, 1), PluralCategory::One);
        assert_eq!(plural_category(&fr, 2), PluralCategory::Other);

        let ru = locale("ru");
        assert_eq!(plural_category(&ru, 1), PluralCategory::One);
        assert_eq!(plural_category(&ru, 21), PluralCategory::One);
        assert_eq!(plural_category(&ru, 2), PluralCategory::Few);
        assert_eq!(plural_category(&ru, 11), PluralCategory::Many);
        assert_eq!(plural_category(&ru, 5), PluralCategory::Many);

        let ar = locale("ar");
        assert_eq!(plural_category(&ar, 0), PluralCategory::Zero);
        assert_eq!(plural_category(&ar, 2), PluralCategory::Two);

        let ja = locale("ja");
        assert_eq!(plural_category(&ja, 1), PluralCategory::Other);
    }

    #[test]
    fn catalog_translates_with_fallback_and_interpolation() {
        let mut catalog = Catalog::new(locale("en"));
        catalog.insert(locale("en"), "greeting", "Hello {name}");
        catalog.insert(locale("de"), "greeting", "Hallo {name}");
        let greeting = catalog
            .translate(&locale("de"), "greeting", &values(&[("name", "Ada")]))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(greeting, "Hallo Ada");
        let fallback = catalog
            .translate(&locale("fr"), "greeting", &values(&[("name", "Ada")]))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(fallback, "Hello Ada");
        assert_eq!(
            catalog.translate(&locale("en"), "missing", &BTreeMap::new()),
            Err(I18nError::MissingKey("missing".to_owned()))
        );
        assert_eq!(
            catalog.translate(&locale("en"), "greeting", &BTreeMap::new()),
            Err(I18nError::MissingArgument("name".to_owned()))
        );
    }

    #[test]
    fn plural_translation_selects_and_falls_back() {
        let mut catalog = Catalog::new(locale("en"));
        catalog.insert(locale("en"), "items.one", "{count} item");
        catalog.insert(locale("en"), "items.other", "{count} items");
        catalog.insert(locale("ru"), "items.one", "{count} предмет");
        catalog.insert(locale("ru"), "items.few", "{count} предмета");
        catalog.insert(locale("ru"), "items.many", "{count} предметов");

        let one = catalog
            .translate_plural(&locale("en"), "items", 1, &BTreeMap::new())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(one, "1 item");
        let many = catalog
            .translate_plural(&locale("en"), "items", 5, &BTreeMap::new())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(many, "5 items");
        let few = catalog
            .translate_plural(&locale("ru"), "items", 3, &BTreeMap::new())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(few, "3 предмета");
        let run = catalog
            .translate_plural(&locale("ru"), "items", 21, &BTreeMap::new())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(run, "21 предмет");
    }

    #[test]
    fn formats_dates_and_numbers_per_locale() {
        let date = Date::new(2026, 3, 9).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(format_date(&locale("en-US"), date), "03/09/2026");
        assert_eq!(format_date(&locale("en-GB"), date), "09/03/2026");
        assert_eq!(format_date(&locale("de"), date), "09.03.2026");
        assert_eq!(format_date(&locale("ja"), date), "2026/03/09");

        assert_eq!(format_number(&locale("en"), 1_234_567), "1,234,567");
        assert_eq!(format_number(&locale("de"), 1_234_567), "1.234.567");
        assert_eq!(format_number(&locale("de"), -42), "-42");
        assert_eq!(format_number(&locale("ja"), 1_234_567), "1234567");
    }
}
