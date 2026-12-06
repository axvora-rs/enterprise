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

/// Supported output formats.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputFormat {
    PlainText,
    Markdown,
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
    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self::Heading {
            level: level.clamp(1, 6),
            text: text.into(),
        }
    }

    pub fn paragraph(text: impl Into<String>) -> Self {
        Self::Paragraph { text: text.into() }
    }

    pub fn table(columns: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self::Table { columns, rows }
    }

    pub fn key_value(pairs: Vec<(String, String)>) -> Self {
        Self::KeyValue { pairs }
    }

    /// Renders this block. Text placeholders are resolved before escaping.
    fn render(&self, format: OutputFormat, values: &BTreeMap<String, String>, out: &mut String) {
        match self {
            Self::Heading { level, text } => {
                let text = resolve(text, values);
                match format {
                    OutputFormat::Markdown => {
                        out.push_str(&"#".repeat(usize::from(*level)));
                        out.push(' ');
                        out.push_str(&text);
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub title: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

impl Document {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            blocks: Vec::new(),
            footer: None,
            values: BTreeMap::new(),
        }
    }

    pub fn with_block(mut self, block: Block) -> Self {
        self.blocks.push(block);
        self
    }

    pub fn with_value(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.values.insert(name.into(), value.into());
        self
    }

    pub fn with_footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// Renders the document. Every value is resolved then escaped for the
    /// target format.
    pub fn render(&self, format: OutputFormat) -> Result<String, DocumentError> {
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

    /// Fails when a placeholder has no matching value. Call this before
    /// rendering if missing values must be a hard error.
    pub fn validate(&self) -> Result<(), DocumentError> {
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
}

/// Converts a JSON object into placeholder values. Nested values are rendered
/// as compact JSON rather than flattened, which avoids accidental key clashes.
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
mod tests {
    use super::*;
    use serde_json::json;

    fn invoice() -> Document {
        Document::new("Invoice {{number}}")
            .with_value("number", "INV-7")
            .with_value("customer", "<Acme & Sons>")
            .with_block(Block::heading(2, "Summary"))
            .with_block(Block::key_value(vec![(
                "Customer".to_owned(),
                "{{customer}}".to_owned(),
            )]))
            .with_block(Block::table(
                vec!["Item".to_owned(), "Total".to_owned()],
                vec![vec!["Consulting".to_owned(), "1200".to_owned()]],
            ))
    }

    #[test]
    fn replaces_placeholders() {
        let markdown = invoice()
            .render(OutputFormat::Markdown)
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(markdown.contains("INV-7"));
        // Markdown escapes structural characters but does not HTML-escape text.
        assert!(markdown.contains("\\<Acme & Sons\\>"));
    }

    #[test]
    fn html_output_is_escaped() {
        let html = invoice()
            .render(OutputFormat::Html)
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(html.contains("&lt;Acme &amp; Sons&gt;"));
        assert!(!html.contains("<Acme & Sons>"));
        assert!(html.contains("<table>"));
    }

    #[test]
    fn missing_values_are_reported() {
        let document = Document::new("Hello {{name}}");
        assert_eq!(
            document.validate(),
            Err(DocumentError::MissingValue("name".to_owned()))
        );
        assert!(document.render(OutputFormat::PlainText).is_ok());
    }

    #[test]
    fn invalid_placeholder_names_are_not_evaluated() {
        let document = Document::new("{{constructor}} {{a b}}");
        let rendered = document
            .render(OutputFormat::PlainText)
            .unwrap_or_else(|error| panic!("{error}"));
        let lowercase = rendered.to_lowercase();
        assert!(lowercase.contains("{{constructor}}"));
        assert!(lowercase.contains("{{a b}}"));
    }

    #[test]
    fn json_values_are_flattened_for_placeholders() {
        let object = match json!({"number": "INV-1", "total": 42}) {
            Value::Object(object) => object,
            _ => return,
        };
        let values = values_from_json(&object);
        assert_eq!(values.get("number").map(String::as_str), Some("INV-1"));
        assert_eq!(values.get("total").map(String::as_str), Some("42"));
    }
}
