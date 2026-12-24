//! Safe document templating and rendering.
//!
//! Documents are built from typed blocks rather than raw HTML, so a rendered
//! document cannot inject markup through user data. Placeholders use the
//! restricted `{{name}}` form and are resolved against a flat value map; there
//! are no expressions, includes, or function calls.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Maximum body blocks on one document.
pub const MAX_DOCUMENT_BLOCKS: usize = 1_000;
/// Maximum placeholder values on one document.
pub const MAX_DOCUMENT_VALUES: usize = 1_000;
/// Maximum key/value pairs in one [`Block::KeyValue`].
pub const MAX_KEY_VALUE_PAIRS: usize = 1_000;
/// Maximum columns in one [`Block::Table`].
pub const MAX_TABLE_COLUMNS: usize = 64;
/// Maximum data rows in one [`Block::Table`].
pub const MAX_TABLE_ROWS: usize = 1_000;
/// Maximum UTF-8 bytes in one table cell or column header string.
pub const MAX_TABLE_CELL_BYTES: usize = 8_192;

/// Supported output formats.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputFormat {
    /// Plain text with no markup; headings are upper-cased.
    PlainText,
    /// Markdown with structural characters escaped in resolved text.
    Markdown,
    /// A complete HTML document with all resolved text escaped.
    Html,
}

/// A block in a document body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    KeyValue {
        pairs: Vec<(String, String)>,
    },
}

impl Block {
    /// Builds a heading block, clamping `level` to the HTML range `1..=6`.
    ///
    /// ```
    /// use axvora_documents::Block;
    ///
    /// assert_eq!(Block::heading(0, "Title"), Block::heading(1, "Title"));
    /// assert_eq!(Block::heading(9, "Title"), Block::heading(6, "Title"));
    /// ```
    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self::Heading {
            level: level.clamp(1, 6),
            text: text.into(),
        }
    }

    /// Builds a paragraph block. Placeholders in `text` are resolved at render.
    ///
    /// ```
    /// use axvora_documents::{Block, Document, OutputFormat};
    ///
    /// let document = Document::new("Report")
    ///     .with_value("name", "Ada")
    ///     .with_block(Block::paragraph("Hello {{name}}"));
    /// let text = document.render(OutputFormat::PlainText)?;
    /// assert!(text.contains("Hello Ada"));
    /// # Ok::<(), axvora_documents::DocumentError>(())
    /// ```
    pub fn paragraph(text: impl Into<String>) -> Self {
        Self::Paragraph { text: text.into() }
    }

    /// Builds a table block from explicit columns and rows.
    ///
    /// Each row is rendered as given; callers are responsible for matching the
    /// column count when a well-formed table is required. Size limits are
    /// enforced by [`Document::validate`] and [`Document::render`].
    pub fn table(columns: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self::Table { columns, rows }
    }

    /// Builds a key/value block rendered as bold pairs in Markdown.
    pub fn key_value(pairs: Vec<(String, String)>) -> Self {
        Self::KeyValue { pairs }
    }

    /// Renders this block. Text placeholders are resolved before escaping.
    fn render(&self, format: OutputFormat, values: &BTreeMap<String, String>, out: &mut String) {
        match self {
            Self::Heading { level, text } => {
                let text = resolve(text, values);
                // `Deserialize` bypasses `Block::heading`, so clamp again here to
                // keep untrusted documents from emitting `<h255>` or 255 `#`.
                let level = (*level).clamp(1, 6);
                match format {
                    OutputFormat::Markdown => {
                        out.push_str(&"#".repeat(usize::from(level)));
                        out.push(' ');
                        out.push_str(&escape_markdown(&text));
                        out.push_str("\n\n");
                    }
                    OutputFormat::Html => {
                        out.push_str(&format!("<h{level}>{}</h{level}>\n", escape_html(&text)));
                    }
                    OutputFormat::PlainText => {
                        out.push_str(&text.to_uppercase());
                        out.push_str("\n\n");
                    }
                }
            }
            Self::Paragraph { text } => {
                let text = resolve(text, values);
                match format {
                    OutputFormat::Markdown => {
                        out.push_str(&escape_markdown(&text));
                        out.push_str("\n\n");
                    }
                    OutputFormat::Html => {
                        out.push_str("<p>");
                        out.push_str(&escape_html(&text));
                        out.push_str("</p>\n");
                    }
                    OutputFormat::PlainText => {
                        out.push_str(&text);
                        out.push_str("\n\n");
                    }
                }
            }
            Self::Table { columns, rows } => match format {
                OutputFormat::Markdown => {
                    out.push('|');
                    for column in columns {
                        out.push(' ');
                        out.push_str(&escape_markdown(&resolve(column, values)));
                        out.push_str(" |");
                    }
                    out.push('\n');
                    out.push('|');
                    for _ in columns {
                        out.push_str(" --- |");
                    }
                    out.push('\n');
                    for row in rows {
                        out.push('|');
                        for cell in row {
                            out.push(' ');
                            out.push_str(&escape_markdown(&resolve(cell, values)));
                            out.push_str(" |");
                        }
                        out.push('\n');
                    }
                    out.push('\n');
                }
                OutputFormat::Html => {
                    out.push_str("<table>\n<thead><tr>");
                    for column in columns {
                        out.push_str("<th>");
                        out.push_str(&escape_html(&resolve(column, values)));
                        out.push_str("</th>");
                    }
                    out.push_str("</tr></thead>\n<tbody>\n");
                    for row in rows {
                        out.push_str("<tr>");
                        for cell in row {
                            out.push_str("<td>");
                            out.push_str(&escape_html(&resolve(cell, values)));
                            out.push_str("</td>");
                        }
                        out.push_str("</tr>\n");
                    }
                    out.push_str("</tbody>\n</table>\n");
                }
                OutputFormat::PlainText => {
                    for row in rows {
                        let cells: Vec<_> = row.iter().map(|cell| resolve(cell, values)).collect();
                        out.push_str(&cells.join(" | "));
                        out.push('\n');
                    }
                    out.push('\n');
                }
            },
            Self::KeyValue { pairs } => {
                for (key, value) in pairs {
                    let key = resolve(key, values);
                    let value = resolve(value, values);
                    match format {
                        OutputFormat::Html => {
                            out.push_str(&format!(
                                "<p><strong>{}</strong>: {}</p>\n",
                                escape_html(&key),
                                escape_html(&value)
                            ));
                        }
                        OutputFormat::Markdown => {
                            out.push_str(&format!(
                                "**{}:** {}\n\n",
                                escape_markdown(&key),
                                escape_markdown(&value)
                            ));
                        }
                        OutputFormat::PlainText => {
                            out.push_str(&format!("{key}: {value}\n"));
                        }
                    }
                }
                out.push('\n');
            }
        }
    }
}

/// A complete document with a title, body blocks, and optional footer.
///
/// ```
/// use axvora_documents::{Block, Document, OutputFormat};
///
/// let document = Document::new("Invoice {{number}}")
///     .with_value("number", "INV-7")
///     .with_block(Block::paragraph("Thanks for your business."));
/// let html = document.render(OutputFormat::Html)?;
/// assert!(html.contains("Invoice INV-7"));
/// # Ok::<(), axvora_documents::DocumentError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    /// Document title, rendered as the top-level heading and HTML `<title>`.
    pub title: String,
    /// Body blocks rendered in order.
    #[serde(default)]
    pub blocks: Vec<Block>,
    /// Optional footer rendered after the body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    /// Flat placeholder values referenced by `{{name}}` markers.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

impl Document {
    /// Creates a document with the given title and no blocks.
    ///
    /// ```
    /// use axvora_documents::Document;
    ///
    /// let document = Document::new("Quarterly report");
    /// assert_eq!(document.title, "Quarterly report");
    /// assert!(document.blocks.is_empty());
    /// ```
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            blocks: Vec::new(),
            footer: None,
            values: BTreeMap::new(),
        }
    }

    /// Appends a body block and returns the document for chaining.
    ///
    /// ```
    /// use axvora_documents::{Block, Document};
    ///
    /// let document = Document::new("Report").with_block(Block::paragraph("Body"));
    /// assert_eq!(document.blocks.len(), 1);
    /// ```
    pub fn with_block(mut self, block: Block) -> Self {
        self.blocks.push(block);
        self
    }

    /// Inserts a placeholder value and returns the document for chaining.
    ///
    /// Later calls for the same `name` replace the earlier value.
    ///
    /// ```
    /// use axvora_documents::Document;
    ///
    /// let document = Document::new("Report").with_value("name", "Ada");
    /// assert_eq!(document.values.get("name").map(String::as_str), Some("Ada"));
    /// ```
    pub fn with_value(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.values.insert(name.into(), value.into());
        self
    }

    /// Sets the footer and returns the document for chaining.
    ///
    /// ```
    /// use axvora_documents::Document;
    ///
    /// let document = Document::new("Report").with_footer("Confidential");
    /// assert_eq!(document.footer.as_deref(), Some("Confidential"));
    /// ```
    pub fn with_footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// Renders the document. Every value is resolved then escaped for the
    /// target format.
    ///
    /// Fails closed when block, value, or table collections exceed the
    /// documented limits. Unresolved or malformed placeholders are left intact
    /// rather than replaced. Use [`Document::validate`] before rendering to
    /// turn a missing value into an error.
    ///
    /// ```
    /// use axvora_documents::{Document, OutputFormat};
    ///
    /// let document = Document::new("Hello <world>");
    /// let html = document.render(OutputFormat::Html)?;
    /// assert!(html.contains("Hello &lt;world&gt;"));
    /// # Ok::<(), axvora_documents::DocumentError>(())
    /// ```
    pub fn render(&self, format: OutputFormat) -> Result<String, DocumentError> {
        self.check_bounds()?;
        let mut out = String::new();
        let title = resolve(&self.title, &self.values);
        match format {
            OutputFormat::Markdown => {
                out.push_str("# ");
                out.push_str(&escape_markdown(&title));
                out.push_str("\n\n");
            }
            OutputFormat::Html => {
                out.push_str("<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>");
                out.push_str(&escape_html(&title));
                out.push_str("</title></head><body>\n");
            }
            OutputFormat::PlainText => {
                out.push_str(&title.to_uppercase());
                out.push_str("\n\n");
            }
        }
        for block in &self.blocks {
            block.render(format, &self.values, &mut out);
        }
        if let Some(footer) = &self.footer {
            let footer = resolve(footer, &self.values);
            match format {
                OutputFormat::Html => {
                    out.push_str("<footer>");
                    out.push_str(&escape_html(&footer));
                    out.push_str("</footer>\n");
                }
                OutputFormat::Markdown => {
                    out.push_str("---\n\n");
                    out.push_str(&escape_markdown(&footer));
                    out.push('\n');
                }
                OutputFormat::PlainText => {
                    out.push_str(&footer);
                    out.push('\n');
                }
            }
        }
        if format == OutputFormat::Html {
            out.push_str("</body></html>\n");
        }
        Ok(out)
    }

    /// Fails when a placeholder has no matching value, or when document
    /// collections exceed the documented limits. Call this before rendering if
    /// missing values must be a hard error.
    pub fn validate(&self) -> Result<(), DocumentError> {
        self.check_bounds()?;
        let check = |text: &str| {
            for name in placeholders(text) {
                if !self.values.contains_key(&name) {
                    return Err(DocumentError::MissingValue(name));
                }
            }
            Ok(())
        };
        check(&self.title)?;
        for block in &self.blocks {
            match block {
                Block::Heading { text, .. } | Block::Paragraph { text } => check(text)?,
                Block::Table { columns, rows } => {
                    for column in columns {
                        check(column)?;
                    }
                    for row in rows {
                        for cell in row {
                            check(cell)?;
                        }
                    }
                }
                Block::KeyValue { pairs } => {
                    for (key, value) in pairs {
                        check(key)?;
                        check(value)?;
                    }
                }
            }
        }
        if let Some(footer) = &self.footer {
            check(footer)?;
        }
        Ok(())
    }

    fn check_bounds(&self) -> Result<(), DocumentError> {
        if self.blocks.len() > MAX_DOCUMENT_BLOCKS {
            return Err(DocumentError::TooManyBlocks {
                count: self.blocks.len(),
                max: MAX_DOCUMENT_BLOCKS,
            });
        }
        if self.values.len() > MAX_DOCUMENT_VALUES {
            return Err(DocumentError::TooManyValues {
                count: self.values.len(),
                max: MAX_DOCUMENT_VALUES,
            });
        }
        for block in &self.blocks {
            match block {
                Block::Table { columns, rows } => {
                    if columns.len() > MAX_TABLE_COLUMNS {
                        return Err(DocumentError::TooManyTableColumns {
                            count: columns.len(),
                            max: MAX_TABLE_COLUMNS,
                        });
                    }
                    if rows.len() > MAX_TABLE_ROWS {
                        return Err(DocumentError::TooManyTableRows {
                            count: rows.len(),
                            max: MAX_TABLE_ROWS,
                        });
                    }
                    for column in columns {
                        if column.len() > MAX_TABLE_CELL_BYTES {
                            return Err(DocumentError::TableCellTooLarge {
                                limit: MAX_TABLE_CELL_BYTES,
                            });
                        }
                    }
                    for row in rows {
                        for cell in row {
                            if cell.len() > MAX_TABLE_CELL_BYTES {
                                return Err(DocumentError::TableCellTooLarge {
                                    limit: MAX_TABLE_CELL_BYTES,
                                });
                            }
                        }
                    }
                }
                Block::KeyValue { pairs } => {
                    if pairs.len() > MAX_KEY_VALUE_PAIRS {
                        return Err(DocumentError::TooManyKeyValuePairs {
                            count: pairs.len(),
                            max: MAX_KEY_VALUE_PAIRS,
                        });
                    }
                }
                Block::Heading { .. } | Block::Paragraph { .. } => {}
            }
        }
        Ok(())
    }
}

/// Extracts placeholder names from `{{name}}` markers.
fn placeholders(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let name = after[..end].trim();
        if is_valid_name(name) {
            names.push(name.to_owned());
        }
        rest = &after[end + 2..];
    }
    names
}

fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'.')
        })
}

/// Resolves known placeholders. Unknown placeholders are left intact so
/// [`Document::validate`] can report them.
fn resolve(text: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = after[..end].trim();
        match values.get(name) {
            Some(value) if is_valid_name(name) => out.push_str(value),
            _ => {
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn escape_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(
            character,
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '<' | '>' | '#' | '|'
        ) {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

/// Document failures.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum DocumentError {
    #[error("placeholder `{{{0}}}` has no value")]
    MissingValue(String),
    #[error("document has {count} blocks (max {max})")]
    TooManyBlocks { count: usize, max: usize },
    #[error("document has {count} values (max {max})")]
    TooManyValues { count: usize, max: usize },
    #[error("key/value block has {count} pairs (max {max})")]
    TooManyKeyValuePairs { count: usize, max: usize },
    #[error("table has {count} columns (max {max})")]
    TooManyTableColumns { count: usize, max: usize },
    #[error("table has {count} rows (max {max})")]
    TooManyTableRows { count: usize, max: usize },
    #[error("a table cell exceeds the {limit} byte limit")]
    TableCellTooLarge { limit: usize },
}

/// Converts a JSON object into placeholder values. Nested values are rendered
/// as compact JSON rather than flattened, which avoids accidental key clashes.
///
/// ```
/// use axvora_documents::values_from_json;
/// use serde_json::json;
///
/// let serde_json::Value::Object(object) = json!({ "total": 42 }) else {
///     unreachable!();
/// };
/// let values = values_from_json(&object);
/// assert_eq!(values.get("total").map(String::as_str), Some("42"));
/// ```
pub fn values_from_json(object: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
    object
        .iter()
        .map(|(key, value)| {
            let rendered = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (key.clone(), rendered)
        })
        .collect()
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
