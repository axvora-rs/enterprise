//! Locale negotiation, message catalogs, pluralization, and formatting.
//!
//! Locales are the subset of BCP 47 needed by most applications: a lowercase
//! language and an optional region (`en`, `en-US`, `pt-BR`). Scripts and
//! variants are not modelled. Catalogs fall back from the requested locale to a
//! configured default locale, and plural forms follow the CLDR categories for
//! the languages implemented here. Applications can register a
//! [`PluralRules`] override for any other language without changing the crate.
//!
//! Formatting helpers are intentionally small. They cover dates and integers,
//! not the full ICU surface.

mod catalog;
mod error;
mod format;
mod locale;
mod negotiation;

pub use catalog::Catalog;
pub use error::I18nError;
pub use format::{format_date, format_number};
pub use locale::{Locale, PluralCategory, PluralRules, plural_category};
pub use negotiation::{MAX_ACCEPT_LANGUAGE_RANGES, negotiate};

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
