use std::collections::BTreeMap;
use std::io::{Read, Write};

use crate::{Column, TransferError, TransferLimits, validate_headers};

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
    let headers = validate_headers(columns.iter().map(|column| column.name.as_str()))?;
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet.set_name(sheet_name).map_err(xlsx_error)?;
    for (index, header) in headers.iter().enumerate() {
        let column_index =
            u16::try_from(index).map_err(|_| TransferError::TooManyColumns(columns.len()))?;
        worksheet
            .write_string(0, column_index, header)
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
