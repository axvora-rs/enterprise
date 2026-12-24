use super::*;
use jiff::civil::Date;
use std::collections::BTreeMap;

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
fn negotiation_ignores_ranges_beyond_the_accept_language_cap() {
    let supported = [locale("en"), locale("zz")];
    // Fill the cap with accepted `en` ranges, then append a high-quality `zz`
    // range that must be ignored once the limit is reached.
    let mut header = (0..MAX_ACCEPT_LANGUAGE_RANGES)
        .map(|_| "en;q=0.5".to_owned())
        .collect::<Vec<_>>()
        .join(", ");
    header.push_str(", zz;q=1.0");
    assert_eq!(negotiate(&header, &supported), Some(locale("en")));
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
