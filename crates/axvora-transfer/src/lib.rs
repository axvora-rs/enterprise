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

use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};

use quick_xml::{
    Reader as XmlReader, Writer as XmlWriter,
    events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent},
};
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
    /// Prefix cells beginning with `=`, `+`, `-`, `@`, tab, or carriage return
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

/// Writes rows as CSV without buffering the dataset.
///
/// The first row is the header row unless [`CsvOptions::has_headers`] is false.
/// Each row must match the header width; mismatches are rejected rather than
/// silently producing a ragged file.
pub fn export_csv<W: Write>(
    writer: W,
    columns: &[Column],
    rows: impl IntoIterator<Item = Vec<String>>,
    options: CsvOptions,
) -> Result<u64, TransferError> {
    let limits = TransferLimits::default();
    if columns.is_empty() {
        return Err(TransferError::NoColumns);
    }
    if columns.len() > limits.max_columns {
        return Err(TransferError::TooManyColumns(columns.len()));
    }
    let mut csv = csv::WriterBuilder::new()
        .delimiter(options.delimiter)
        .from_writer(writer);
    if options.has_headers {
        let headers = columns.iter().map(|column| column.name.as_str());
        csv.write_record(headers)
            .map_err(|error| TransferError::Write(error.to_string()))?;
    }
    let mut written = 0u64;
    for row in rows {
        if row.len() != columns.len() {
            return Err(TransferError::RowWidth {
                expected: columns.len(),
                actual: row.len(),
            });
        }
        written = written.saturating_add(1);
        if written as usize > limits.max_rows {
            return Err(TransferError::TooManyRows);
        }
        let record: Vec<String> = row
            .into_iter()
            .map(|cell| {
                if options.sanitize_formulas {
                    sanitize_cell(&cell)
                } else {
                    cell
                }
            })
            .collect();
        csv.write_record(&record)
            .map_err(|error| TransferError::Write(error.to_string()))?;
    }
    csv.flush()
        .map_err(|error| TransferError::Write(error.to_string()))?;
    Ok(written)
}

/// Streams CSV rows. The iterator yields owned maps so callers can process and
/// discard each row immediately.
pub struct CsvImport<R: Read> {
    reader: csv::Reader<R>,
    headers: Vec<String>,
    options: CsvOptions,
    rows: usize,
}

impl<R: Read> CsvImport<R> {
    pub fn new(source: R, options: CsvOptions) -> Result<Self, TransferError> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(options.delimiter)
            .has_headers(options.has_headers)
            .flexible(false)
            .from_reader(source);
        let headers = if options.has_headers {
            let headers = reader
                .headers()
                .map_err(|error| TransferError::Read(error.to_string()))?;
            validate_headers(headers.iter())?
        } else {
            Vec::new()
        };
        Ok(Self {
            reader,
            headers,
            options,
            rows: 0,
        })
    }

    pub fn headers(&self) -> &[String] {
        &self.headers
    }

    /// Reads the next row as a column-to-value map. Without headers, keys are
    /// `column_0`, `column_1`, and so on.
    pub fn next_row(&mut self) -> Option<Result<BTreeMap<String, String>, TransferError>> {
        let limits = TransferLimits::default();
        let record = match self.reader.records().next() {
            None => return None,
            Some(Err(error)) => return Some(Err(TransferError::Read(error.to_string()))),
            Some(Ok(record)) => record,
        };
        self.rows = self.rows.saturating_add(1);
        if self.rows > limits.max_rows {
            return Some(Err(TransferError::TooManyRows));
        }
        if record.len() > limits.max_columns {
            return Some(Err(TransferError::TooManyColumns(record.len())));
        }
        for field in &record {
            if field.len() > limits.max_field_bytes {
                return Some(Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                }));
            }
        }
        let mut values = BTreeMap::new();
        for (index, field) in record.iter().enumerate() {
            let key = self
                .headers
                .get(index)
                .cloned()
                .unwrap_or_else(|| format!("column_{index}"));
            values.insert(key, field.to_owned());
        }
        if self.options.has_headers {
            let missing = self
                .headers
                .iter()
                .find(|header| !values.contains_key(header.as_str()));
            if let Some(header) = missing {
                return Some(Err(TransferError::MissingColumn(header.clone())));
            }
        }
        Some(Ok(values))
    }
}

/// Writes newline-delimited JSON without buffering the dataset.
pub fn export_json_lines<W: Write>(
    writer: W,
    rows: impl IntoIterator<Item = serde_json::Value>,
) -> Result<u64, TransferError> {
    let mut writer = std::io::BufWriter::new(writer);
    let mut written = 0u64;
    let limits = TransferLimits::default();
    for row in rows {
        written = written.saturating_add(1);
        if written as usize > limits.max_rows {
            return Err(TransferError::TooManyRows);
        }
        serde_json::to_writer(&mut writer, &row)
            .map_err(|error| TransferError::Write(error.to_string()))?;
        writer
            .write_all(b"\n")
            .map_err(|error| TransferError::Write(error.to_string()))?;
    }
    writer
        .flush()
        .map_err(|error| TransferError::Write(error.to_string()))?;
    Ok(written)
}

/// Writes a row-oriented XML document without buffering the dataset.
///
/// The shape is stable and unambiguous for arbitrary column names:
///
/// ```xml
/// <rows>
///   <row><field name="email">alice@example.test</field></row>
/// </rows>
/// ```
///
/// Text and attribute values are escaped by the XML writer.
pub fn export_xml<W: Write>(
    writer: W,
    columns: &[Column],
    rows: impl IntoIterator<Item = Vec<String>>,
) -> Result<u64, TransferError> {
    let limits = TransferLimits::default();
    if columns.is_empty() {
        return Err(TransferError::NoColumns);
    }
    if columns.len() > limits.max_columns {
        return Err(TransferError::TooManyColumns(columns.len()));
    }
    let mut xml = XmlWriter::new(writer);
    xml.write_event(XmlEvent::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(|error| TransferError::Write(error.to_string()))?;
    xml.write_event(XmlEvent::Start(BytesStart::new("rows")))
        .map_err(|error| TransferError::Write(error.to_string()))?;
    let mut written = 0u64;
    for row in rows {
        if row.len() != columns.len() {
            return Err(TransferError::RowWidth {
                expected: columns.len(),
                actual: row.len(),
            });
        }
        written = written.saturating_add(1);
        if written as usize > limits.max_rows {
            return Err(TransferError::TooManyRows);
        }
        xml.write_event(XmlEvent::Start(BytesStart::new("row")))
            .map_err(|error| TransferError::Write(error.to_string()))?;
        for (column, cell) in columns.iter().zip(&row) {
            if cell.len() > limits.max_field_bytes {
                return Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                });
            }
            let mut field = BytesStart::new("field");
            field.push_attribute(("name", column.name.as_str()));
            xml.write_event(XmlEvent::Start(field))
                .map_err(|error| TransferError::Write(error.to_string()))?;
            xml.write_event(XmlEvent::Text(BytesText::new(cell)))
                .map_err(|error| TransferError::Write(error.to_string()))?;
            xml.write_event(XmlEvent::End(BytesEnd::new("field")))
                .map_err(|error| TransferError::Write(error.to_string()))?;
        }
        xml.write_event(XmlEvent::End(BytesEnd::new("row")))
            .map_err(|error| TransferError::Write(error.to_string()))?;
    }
    xml.write_event(XmlEvent::End(BytesEnd::new("rows")))
        .map_err(|error| TransferError::Write(error.to_string()))?;
    let mut writer = xml.into_inner();
    writer
        .flush()
        .map_err(|error| TransferError::Write(error.to_string()))?;
    Ok(written)
}

/// Streaming reader for the XML shape produced by [`export_xml`].
pub struct XmlImport<R: BufRead> {
    reader: XmlReader<R>,
    buffer: Vec<u8>,
    rows: usize,
    finished: bool,
}

impl<R: BufRead> XmlImport<R> {
    pub fn new(source: R) -> Self {
        let mut reader = XmlReader::from_reader(source);
        reader.config_mut().trim_text(false);
        Self {
            reader,
            buffer: Vec::new(),
            rows: 0,
            finished: false,
        }
    }

    /// Reads the next `<row>` as a column-to-value map.
    pub fn next_row(&mut self) -> Option<Result<BTreeMap<String, String>, TransferError>> {
        if self.finished {
            return None;
        }
        let limits = TransferLimits::default();
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        let mut in_row = false;
        let mut field: Option<String> = None;
        let mut field_value = String::new();
        loop {
            let event = match self.reader.read_event_into(&mut self.buffer) {
                Ok(event) => event,
                Err(error) => {
                    self.finished = true;
                    return Some(Err(TransferError::InvalidXml(error.to_string())));
                }
            };
            match event {
                XmlEvent::Eof => {
                    self.finished = true;
                    return if in_row {
                        Some(Err(TransferError::InvalidXml(
                            "unexpected end of document inside <row>".to_owned(),
                        )))
                    } else {
                        None
                    };
                }
                XmlEvent::Start(start) => {
                    let name = start.name();
                    match name.as_ref() {
                        "rows" | "document" => {}
                        "row" => {
                            if in_row {
                                self.finished = true;
                                return Some(Err(TransferError::InvalidXml(
                                    "nested <row> elements are not supported".to_owned(),
                                )));
                            }
                            in_row = true;
                            values.clear();
                        }
                        "field" if in_row => {
                            if field.is_some() {
                                return Some(Err(TransferError::InvalidXml(
                                    "nested <field> elements are not supported".to_owned(),
                                )));
                            }
                            match field_name(&start) {
                                Ok(name) => {
                                    if values.contains_key(&name) {
                                        return Some(Err(TransferError::DuplicateHeader(name)));
                                    }
                                    field = Some(name);
                                    field_value.clear();
                                }
                                Err(error) => return Some(Err(error)),
                            }
                        }
                        other => {
                            return Some(Err(TransferError::InvalidXml(format!(
                                "unexpected element `<{}>`",
                                other
                            ))));
                        }
                    }
                }
                XmlEvent::Empty(empty) => {
                    if empty.name().as_ref() == "field" && in_row {
                        match field_name(&empty) {
                            Ok(name) => {
                                if values.insert(name.clone(), String::new()).is_some() {
                                    return Some(Err(TransferError::DuplicateHeader(name)));
                                }
                            }
                            Err(error) => return Some(Err(error)),
                        }
                    }
                }
                XmlEvent::Text(text) => {
                    if field.is_some()
                        && let Err(error) = append_field_text(
                            &mut field_value,
                            text.as_ref(),
                            limits.max_field_bytes,
                        )
                    {
                        return Some(Err(error));
                    }
                }
                XmlEvent::CData(cdata) => {
                    if field.is_some()
                        && let Err(error) = append_field_text(
                            &mut field_value,
                            cdata.as_ref(),
                            limits.max_field_bytes,
                        )
                    {
                        return Some(Err(error));
                    }
                }
                XmlEvent::GeneralRef(reference) => {
                    if field.is_some() {
                        match resolve_reference(&reference) {
                            Ok(character) => field_value.push(character),
                            Err(error) => return Some(Err(error)),
                        }
                    }
                }
                XmlEvent::End(end) => match end.name().as_ref() {
                    "field" if in_row => {
                        let Some(name) = field.take() else {
                            return Some(Err(TransferError::InvalidXml(
                                "unexpected `</field>`".to_owned(),
                            )));
                        };
                        if field_value.len() > limits.max_field_bytes {
                            return Some(Err(TransferError::FieldTooLarge {
                                limit: limits.max_field_bytes,
                            }));
                        }
                        values.insert(name, std::mem::take(&mut field_value));
                        if values.len() > limits.max_columns {
                            return Some(Err(TransferError::TooManyColumns(values.len())));
                        }
                    }
                    "row" if in_row => {
                        self.rows = self.rows.saturating_add(1);
                        if self.rows > limits.max_rows {
                            self.finished = true;
                            return Some(Err(TransferError::TooManyRows));
                        }
                        return Some(Ok(std::mem::take(&mut values)));
                    }
                    "rows" | "document" => {
                        self.finished = true;
                        return None;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

fn field_name(start: &BytesStart<'_>) -> Result<String, TransferError> {
    let mut name = None;
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| TransferError::InvalidXml(error.to_string()))?;
        if attribute.key.as_ref() == "name" {
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(|error| TransferError::InvalidXml(error.to_string()))?;
            name = Some(value.into_owned());
        }
    }
    let Some(name) = name else {
        return Err(TransferError::InvalidXml(
            "`<field>` requires a `name` attribute".to_owned(),
        ));
    };
    if name.is_empty() || name.len() > 128 {
        return Err(TransferError::InvalidHeader(name));
    }
    Ok(name)
}

fn resolve_reference(reference: &quick_xml::events::BytesRef<'_>) -> Result<char, TransferError> {
    if let Ok(Some(character)) = reference.resolve_char_ref() {
        return Ok(character);
    }
    match reference.as_ref() {
        "amp" => Ok('&'),
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "quot" => Ok('"'),
        "apos" => Ok('\''),
        other => Err(TransferError::UnknownEntity(other.to_owned())),
    }
}

fn append_field_text(
    field_value: &mut String,
    text: &str,
    max_field_bytes: usize,
) -> Result<(), TransferError> {
    if field_value.len().saturating_add(text.len()) > max_field_bytes {
        return Err(TransferError::FieldTooLarge {
            limit: max_field_bytes,
        });
    }
    field_value.push_str(text);
    Ok(())
}

fn validate_headers<'a>(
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

fn sanitize_cell(cell: &str) -> String {
    match cell.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{cell}"),
        _ => cell.to_owned(),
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

/// XLSX parsing options.
#[cfg(feature = "xlsx")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XlsxOptions {
    /// Treats the first non-empty row as column headers.
    pub has_headers: bool,
    /// Maximum size of the XLSX container accepted for parsing.
    pub max_bytes: u64,
}

#[cfg(feature = "xlsx")]
impl Default for XlsxOptions {
    fn default() -> Self {
        Self {
            has_headers: true,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Writes rows into one XLSX worksheet.
///
/// XLSX is a ZIP container, so the workbook is assembled in memory before it
/// is written to `writer`. Callers must bound the number of rows; this
/// function enforces the shared [`TransferLimits`] bounds and rejects ragged
/// rows.
#[cfg(feature = "xlsx")]
pub fn export_xlsx<W: Write + Send>(
    writer: W,
    sheet_name: &str,
    columns: &[Column],
    rows: impl IntoIterator<Item = Vec<String>>,
) -> Result<u64, TransferError> {
    let limits = TransferLimits::default();
    if columns.is_empty() {
        return Err(TransferError::NoColumns);
    }
    if columns.len() > limits.max_columns {
        return Err(TransferError::TooManyColumns(columns.len()));
    }
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet.set_name(sheet_name).map_err(xlsx_error)?;
    for (index, column) in columns.iter().enumerate() {
        let column_index =
            u16::try_from(index).map_err(|_| TransferError::TooManyColumns(columns.len()))?;
        worksheet
            .write_string(0, column_index, column.name.as_str())
            .map_err(xlsx_error)?;
    }
    let mut written = 0u64;
    for row in rows {
        if row.len() != columns.len() {
            return Err(TransferError::RowWidth {
                expected: columns.len(),
                actual: row.len(),
            });
        }
        written = written.saturating_add(1);
        if written as usize > limits.max_rows {
            return Err(TransferError::TooManyRows);
        }
        let row_index = u32::try_from(written).map_err(|_| TransferError::TooManyRows)?;
        for (index, cell) in row.iter().enumerate() {
            if cell.len() > limits.max_field_bytes {
                return Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                });
            }
            let column_index =
                u16::try_from(index).map_err(|_| TransferError::TooManyColumns(columns.len()))?;
            worksheet
                .write_string(row_index, column_index, cell.as_str())
                .map_err(xlsx_error)?;
        }
    }
    workbook.save_to_writer(writer).map_err(xlsx_error)?;
    Ok(written)
}

#[cfg(feature = "xlsx")]
fn xlsx_error(error: rust_xlsxwriter::XlsxError) -> TransferError {
    TransferError::Write(error.to_string())
}

/// Reads the first worksheet of an XLSX workbook.
///
/// The container is parsed in memory by the spreadsheet library, so the
/// source is read through a byte cap from [`XlsxOptions::max_bytes`] before
/// parsing. Row and column bounds from [`TransferLimits`] are enforced while
/// rows are yielded.
#[cfg(feature = "xlsx")]
pub struct XlsxImport {
    range: calamine::Range<calamine::Data>,
    next: usize,
    headers: Vec<String>,
    has_headers: bool,
    rows: usize,
}

#[cfg(feature = "xlsx")]
impl XlsxImport {
    pub fn new<R: Read>(source: R, options: XlsxOptions) -> Result<Self, TransferError> {
        let mut bytes = Vec::new();
        source
            .take(options.max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| TransferError::Read(error.to_string()))?;
        if bytes.len() as u64 > options.max_bytes {
            return Err(TransferError::FileTooLarge {
                limit: options.max_bytes,
            });
        }
        let cursor = std::io::Cursor::new(bytes);
        use calamine::Reader as _;
        let mut workbook = calamine::open_workbook_auto_from_rs(cursor)
            .map_err(|error| TransferError::Read(error.to_string()))?;
        let range = workbook
            .worksheet_range_at(0)
            .ok_or_else(|| TransferError::Read("workbook has no worksheets".to_owned()))?
            .map_err(|error| TransferError::Read(error.to_string()))?;
        let mut import = Self {
            range,
            next: 0,
            headers: Vec::new(),
            has_headers: options.has_headers,
            rows: 0,
        };
        if import.has_headers {
            import.read_headers()?;
        }
        Ok(import)
    }

    fn read_headers(&mut self) -> Result<(), TransferError> {
        while self.next < self.range.height() {
            let row = self.row_at(self.next)?;
            self.next += 1;
            if row.iter().all(String::is_empty) {
                continue;
            }
            self.headers = validate_headers(row.iter().map(String::as_str))?;
            return Ok(());
        }
        Err(TransferError::NoColumns)
    }

    fn row_at(&self, index: usize) -> Result<Vec<String>, TransferError> {
        let limits = TransferLimits::default();
        let (_, width) = self.range.get_size();
        let mut cells = Vec::new();
        for column in 0..width {
            let text = self
                .range
                .get((index, column))
                .map(ToString::to_string)
                .unwrap_or_default();
            if text.len() > limits.max_field_bytes {
                return Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                });
            }
            cells.push(text);
        }
        // Trailing empty cells are common in spreadsheets and carry no data.
        while cells.last().is_some_and(String::is_empty) {
            cells.pop();
        }
        if cells.len() > limits.max_columns {
            return Err(TransferError::TooManyColumns(cells.len()));
        }
        Ok(cells)
    }

    pub fn headers(&self) -> &[String] {
        &self.headers
    }

    /// Yields the next non-empty row as a column-to-value map. Without
    /// headers, keys are `column_0`, `column_1`, and so on.
    pub fn next_row(&mut self) -> Option<Result<BTreeMap<String, String>, TransferError>> {
        let limits = TransferLimits::default();
        while self.next < self.range.height() {
            let row = match self.row_at(self.next) {
                Ok(row) => row,
                Err(error) => return Some(Err(error)),
            };
            self.next += 1;
            if row.iter().all(String::is_empty) {
                continue;
            }
            self.rows = self.rows.saturating_add(1);
            if self.rows > limits.max_rows {
                return Some(Err(TransferError::TooManyRows));
            }
            if self.has_headers && row.len() > self.headers.len() {
                return Some(Err(TransferError::TooManyColumns(row.len())));
            }
            let mut values = BTreeMap::new();
            for (index, cell) in row.iter().enumerate() {
                if cell.len() > limits.max_field_bytes {
                    return Some(Err(TransferError::FieldTooLarge {
                        limit: limits.max_field_bytes,
                    }));
                }
                let key = self
                    .headers
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| format!("column_{index}"));
                values.insert(key, cell.clone());
            }
            return Some(Ok(values));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<Column> {
        vec![Column::new("name"), Column::new("email")]
    }

    #[test]
    fn exports_and_imports_csv_rows() {
        let mut output = Vec::new();
        let written = export_csv(
            &mut output,
            &columns(),
            vec![
                vec!["Alice".to_owned(), "alice@example.test".to_owned()],
                vec!["Bob".to_owned(), "bob@example.test".to_owned()],
            ],
            CsvOptions::default(),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(written, 2);

        let mut import = CsvImport::new(output.as_slice(), CsvOptions::default())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(import.headers(), ["name", "email"]);
        let second = import
            .next_row()
            .unwrap_or_else(|| panic!("missing row"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(second.get("name").map(String::as_str), Some("Alice"));
        let third = import
            .next_row()
            .unwrap_or_else(|| panic!("missing row"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            third.get("email").map(String::as_str),
            Some("bob@example.test")
        );
        assert!(import.next_row().is_none());
    }

    #[test]
    fn formula_cells_are_neutralised() {
        let mut output = Vec::new();
        export_csv(
            &mut output,
            &[Column::new("value")],
            vec![vec!["=HYPERLINK(\"http://evil\")".to_owned()]],
            CsvOptions::default(),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let text = String::from_utf8(output).unwrap_or_default();
        assert!(text.contains("'=HYPERLINK"));
    }

    #[test]
    fn ragged_rows_are_rejected() {
        let error = export_csv(
            Vec::new(),
            &columns(),
            vec![vec!["only-one".to_owned()]],
            CsvOptions::default(),
        );
        assert!(matches!(error, Err(TransferError::RowWidth { .. })));
    }

    #[test]
    fn duplicate_headers_are_rejected() {
        let input = b"name,name\na,b\n";
        let error = CsvImport::new(input.as_slice(), CsvOptions::default());
        assert!(matches!(error, Err(TransferError::DuplicateHeader(_))));
    }

    #[test]
    fn json_lines_export_is_streamed() {
        let mut output = Vec::new();
        let written = export_json_lines(
            &mut output,
            vec![serde_json::json!({"id": 1}), serde_json::json!({"id": 2})],
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(written, 2);
        let text = String::from_utf8(output).unwrap_or_default();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn exports_and_imports_xml_rows() {
        let mut output = Vec::new();
        let written = export_xml(
            &mut output,
            &columns(),
            vec![
                vec!["Alice & Co".to_owned(), "alice@example.test".to_owned()],
                vec!["<Bob>".to_owned(), "bob@example.test".to_owned()],
            ],
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(written, 2);

        let mut import = XmlImport::new(output.as_slice());
        let first = import
            .next_row()
            .unwrap_or_else(|| panic!("missing row"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(first.get("name").map(String::as_str), Some("Alice & Co"));
        let second = import
            .next_row()
            .unwrap_or_else(|| panic!("missing row"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(second.get("name").map(String::as_str), Some("<Bob>"));
        assert!(import.next_row().is_none());
    }

    #[test]
    fn malformed_xml_is_reported() {
        let mut import = XmlImport::new(&b"<rows><row><field name=\"a\">1</field>"[..]);
        assert!(matches!(
            import.next_row(),
            Some(Err(TransferError::InvalidXml(_)))
        ));
    }

    #[test]
    fn duplicate_xml_fields_are_rejected() {
        let xml = br#"<rows><row><field name="a">1</field><field name="a">2</field></row></rows>"#;
        let mut import = XmlImport::new(&xml[..]);
        assert!(matches!(
            import.next_row(),
            Some(Err(TransferError::DuplicateHeader(_)))
        ));
    }

    #[test]
    fn unknown_xml_entities_are_rejected() {
        let xml = br#"<rows><row><field name="a">&unknown;</field></row></rows>"#;
        let mut import = XmlImport::new(&xml[..]);
        assert!(matches!(
            import.next_row(),
            Some(Err(TransferError::UnknownEntity(_)))
        ));
    }

    #[test]
    fn xml_import_rejects_oversized_fields_as_they_are_read() {
        let value = "x".repeat(TransferLimits::default().max_field_bytes + 1);
        let xml = format!("<rows><row><field name=\"a\">{value}</field></row></rows>");
        let mut import = XmlImport::new(xml.as_bytes());
        assert!(matches!(
            import.next_row(),
            Some(Err(TransferError::FieldTooLarge { .. }))
        ));
    }

    #[cfg(feature = "xlsx")]
    #[test]
    fn exports_and_imports_xlsx_rows() {
        let mut buffer = std::io::Cursor::new(Vec::new());
        let written = export_xlsx(
            &mut buffer,
            "People",
            &columns(),
            vec![
                vec!["Alice".to_owned(), "alice@example.test".to_owned()],
                vec!["Bob".to_owned(), "bob@example.test".to_owned()],
            ],
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(written, 2);

        let mut import = XlsxImport::new(
            std::io::Cursor::new(buffer.into_inner()),
            XlsxOptions::default(),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(import.headers(), ["name", "email"]);
        let first = import
            .next_row()
            .unwrap_or_else(|| panic!("missing row"))
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(first.get("name").map(String::as_str), Some("Alice"));
        assert!(import.next_row().is_some());
        assert!(import.next_row().is_none());
    }

    #[cfg(feature = "xlsx")]
    #[test]
    fn xlsx_byte_cap_is_enforced() {
        let mut buffer = std::io::Cursor::new(Vec::new());
        export_xlsx(
            &mut buffer,
            "Sheet",
            &columns(),
            vec![vec!["A".to_owned(), "B".to_owned()]],
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let error = XlsxImport::new(
            std::io::Cursor::new(buffer.into_inner()),
            XlsxOptions {
                max_bytes: 8,
                ..XlsxOptions::default()
            },
        );
        assert!(matches!(error, Err(TransferError::FileTooLarge { .. })));
    }
}
