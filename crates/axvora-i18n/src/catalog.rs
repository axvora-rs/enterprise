use super::error::I18nError;
use super::locale::{Locale, PluralCategory, PluralRules};
use std::collections::BTreeMap;

/// Message catalog keyed by locale and message key.
#[derive(Clone, Debug)]
pub struct Catalog {
    default_locale: Locale,
    messages: BTreeMap<Locale, BTreeMap<String, String>>,
    plural_rules: PluralRules,
}

impl Catalog {
    /// Creates an empty catalog with a fallback locale.
    pub fn new(default_locale: Locale) -> Self {
        Self {
            default_locale,
            messages: BTreeMap::new(),
            plural_rules: PluralRules::default(),
        }
    }

    /// Replaces the catalog's pluralization overrides.
    pub fn with_plural_rules(mut self, plural_rules: PluralRules) -> Self {
        self.plural_rules = plural_rules;
        self
    }

    /// Registers an application plural rule for `language`, overriding the
    /// built-in CLDR selection used by [`Catalog::translate_plural`].
    pub fn with_plural_rule(
        mut self,
        language: impl AsRef<str>,
        rule: impl Fn(u64) -> PluralCategory + Send + Sync + 'static,
    ) -> Self {
        self.plural_rules.set_rule(language, rule);
        self
    }

    /// Pluralization rules used by this catalog.
    pub fn plural_rules(&self) -> &PluralRules {
        &self.plural_rules
    }

    /// Locale used when a key is missing from the requested locale.
    pub fn default_locale(&self) -> &Locale {
        &self.default_locale
    }

    /// Adds or replaces one message for a locale.
    pub fn insert(&mut self, locale: Locale, key: impl Into<String>, message: impl Into<String>) {
        self.messages
            .entry(locale)
            .or_default()
            .insert(key.into(), message.into());
    }

    /// Whether the catalog holds any message for `locale`.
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
        let category = self.plural_rules.category(locale, count);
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
            return Err(I18nError::UnterminatedPlaceholder(rest[start..].to_owned()));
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
