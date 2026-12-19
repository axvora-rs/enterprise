//! Streaming CSV, JSON-lines, XML, and (optionally) XLSX import and export.
//!
//! Row-oriented formats never load the full dataset into memory. Export
//! sanitizes leading formula characters so spreadsheet applications do not
//! interpret user data as formulas, and import enforces bounded row and column
//! counts to resist resource exhaustion.
//!
//! XLSX support is behind the `xlsx` feature. The XLSX container is a ZIP
//! archive, so the workbook is assembled in memory by the writer and read in
//! memory by the parser; the import path therefore enforces a byte cap before
//! parsing.

mod csv_io;
mod jsonl;
#[cfg(feature = "xlsx")]
mod xlsx;
mod xml_io;

pub use csv_io::{CsvImport, export_csv};
pub use jsonl::export_json_lines;
#[cfg(feature = "xlsx")]
pub use xlsx::{XlsxImport, XlsxOptions, export_xlsx};
pub use xml_io::{XmlImport, export_xml};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Column definition for an export.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    #[serde(default)]
    pub required: bool,
}

impl Column {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: false,
        }
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
}

/// Import/export limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferLimits {
    pub max_columns: usize,
    pub max_rows: usize,
    pub max_field_bytes: usize,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            max_columns: 256,
            max_rows: 1_000_000,
            max_field_bytes: 64 * 1024,
        }
    }
}

/// Options controlling CSV parsing and rendering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CsvOptions {
    pub delimiter: u8,
    pub has_headers: bool,
    /// Prefix cells beginning with `=`, `+`, `-`, `@`, tab, line feed, or carriage return
    /// with an apostrophe so spreadsheets treat them as text.
    pub sanitize_formulas: bool,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            has_headers: true,
            sanitize_formulas: true,
        }
    }
}

pub(crate) fn validate_headers<'a>(
    headers: impl Iterator<Item = &'a str>,
) -> Result<Vec<String>, TransferError> {
    let limits = TransferLimits::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut result = Vec::new();
    for header in headers {
        let header = header.trim();
        if header.is_empty() {
            return Err(TransferError::InvalidHeader(String::new()));
        }
        if header.len() > 128 {
            return Err(TransferError::InvalidHeader(header.to_owned()));
        }
        if !seen.insert(header.to_owned()) {
            return Err(TransferError::DuplicateHeader(header.to_owned()));
        }
        result.push(header.to_owned());
        if result.len() > limits.max_columns {
            return Err(TransferError::TooManyColumns(result.len()));
        }
    }
    if result.is_empty() {
        return Err(TransferError::NoColumns);
    }
    Ok(result)
}

pub(crate) fn sanitize_cell(cell: &str) -> String {
    let is_formula_prefix =
        |character| matches!(character, '=' | '+' | '-' | '@' | '\t' | '\n' | '\r');
    if cell.chars().next().is_some_and(is_formula_prefix)
        || cell
            .trim_start()
            .chars()
            .next()
            .is_some_and(is_formula_prefix)
    {
        format!("'{cell}")
    } else {
        cell.to_owned()
    }
}

/// Transfer failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TransferError {
    #[error("at least one column is required")]
    NoColumns,
    #[error("too many columns ({0})")]
    TooManyColumns(usize),
    #[error("too many rows")]
    TooManyRows,
    #[error("a field exceeds the {limit} byte limit")]
    FieldTooLarge { limit: usize },
    #[error("row width {actual} does not match the {expected} declared columns")]
    RowWidth { expected: usize, actual: usize },
    #[error("invalid column header `{0}`")]
    InvalidHeader(String),
    #[error("duplicate column header `{0}`")]
    DuplicateHeader(String),
    #[error("missing column `{0}`")]
    MissingColumn(String),
    #[error("invalid XML: {0}")]
    InvalidXml(String),
    #[error("unsupported XML entity `&{0};`")]
    UnknownEntity(String),
    #[error("the file exceeds the {limit} byte limit")]
    FileTooLarge { limit: u64 },
    #[error("read failed: {0}")]
    Read(String),
    #[error("write failed: {0}")]
    Write(String),
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
