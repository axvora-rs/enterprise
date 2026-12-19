use std::collections::BTreeMap;
use std::io::{Read, Write};

use crate::{Column, CsvOptions, TransferError, TransferLimits, sanitize_cell, validate_headers};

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
    let headers = validate_headers(columns.iter().map(|column| column.name.as_str()))?;
    let mut csv = csv::WriterBuilder::new()
        .delimiter(options.delimiter)
        .from_writer(writer);
    if options.has_headers {
        let headers: Vec<String> = headers
            .iter()
            .map(|header| {
                if options.sanitize_formulas {
                    sanitize_cell(header)
                } else {
                    header.clone()
                }
            })
            .collect();
        if let Some(header) = headers.iter().find(|header| header.len() > 128) {
            return Err(TransferError::InvalidHeader(header.clone()));
        }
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
        if record
            .iter()
            .any(|cell| cell.len() > limits.max_field_bytes)
        {
            return Err(TransferError::FieldTooLarge {
                limit: limits.max_field_bytes,
            });
        }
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
