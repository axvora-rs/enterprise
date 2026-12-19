use super::error::I18nError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

/// A language with an optional region.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Locale {
    pub(crate) language: String,
    pub(crate) region: Option<String>,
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

    /// Lowercase primary language subtag, for example `en`.
    pub fn language(&self) -> &str {
        &self.language
    }

    /// Optional uppercase region subtag, for example `US` or `419`.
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
    /// No items, where the language distinguishes it.
    Zero,
    /// Exactly one item.
    One,
    /// Exactly two items.
    Two,
    /// A small group, typically 2–4.
    Few,
    /// A larger group, typically 5–20.
    Many,
    /// The default category used when no other applies.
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

type PluralRule = Arc<dyn Fn(u64) -> PluralCategory + Send + Sync>;

/// Per-language pluralization overrides layered over the built-in CLDR rules.
///
/// [`plural_category`] covers a fixed set of languages. Applications that
/// target other languages register a rule per language tag instead of forking
/// the catalog. A registered rule replaces the built-in selection for that
/// language only; unregistered languages keep the default behaviour.
#[derive(Clone, Default)]
pub struct PluralRules {
    rules: BTreeMap<String, PluralRule>,
}

impl std::fmt::Debug for PluralRules {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluralRules")
            .field("languages", &self.rules.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl PluralRules {
    /// Creates an empty override set that defers to the built-in rules.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces the plural rule for `language` and returns `self`.
    ///
    /// `language` is normalized to lowercase and the rule receives the absolute
    /// count.
    pub fn with_rule(
        mut self,
        language: impl AsRef<str>,
        rule: impl Fn(u64) -> PluralCategory + Send + Sync + 'static,
    ) -> Self {
        self.set_rule(language, rule);
        self
    }

    /// Registers or replaces the plural rule for `language` in place.
    pub fn set_rule(
        &mut self,
        language: impl AsRef<str>,
        rule: impl Fn(u64) -> PluralCategory + Send + Sync + 'static,
    ) {
        self.rules.insert(
            language.as_ref().trim().to_ascii_lowercase(),
            Arc::new(rule),
        );
    }

    /// Whether a custom rule is registered for `locale`'s language.
    pub fn has_rule(&self, locale: &Locale) -> bool {
        self.rules.contains_key(locale.language())
    }

    /// Selects the plural category for `count` in `locale`, preferring a
    /// registered rule over the built-in CLDR selection.
    pub fn category(&self, locale: &Locale, count: i64) -> PluralCategory {
        match self.rules.get(locale.language()) {
            Some(rule) => rule(count.unsigned_abs()),
            None => plural_category(locale, count),
        }
    }
}
