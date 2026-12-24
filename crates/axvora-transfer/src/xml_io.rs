use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use quick_xml::{
    Reader as XmlReader, Writer as XmlWriter,
    events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent},
};

use crate::{Column, TransferError, TransferLimits, validate_headers};

pub fn export_xml<W: Write>(
    writer: W,
    columns: &[Column],
    rows: impl IntoIterator<Item = Vec<String>>,
) -> Result<u64, TransferError> {
    let limits = TransferLimits::default();
    let headers = validate_headers(columns.iter().map(|column| column.name.as_str()))?;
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
        for (header, cell) in headers.iter().zip(&row) {
            if cell.len() > limits.max_field_bytes {
                return Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                });
            }
            let mut field = BytesStart::new("field");
            field.push_attribute(("name", header.as_str()));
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
                    if let Err(error) = handle_start(
                        &start,
                        &mut in_row,
                        &mut values,
                        &mut field,
                        &mut field_value,
                    ) {
                        if matches!(
                            error,
                            TransferError::InvalidXml(ref message)
                                if message.contains("nested <row>")
                        ) {
                            self.finished = true;
                        }
                        return Some(Err(error));
                    }
                }
                XmlEvent::Empty(empty) => {
                    if let Err(error) = handle_empty_field(&empty, in_row, &mut values) {
                        return Some(Err(error));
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
                            Ok(character) => {
                                let mut encoded = [0; 4];
                                let text = character.encode_utf8(&mut encoded);
                                if let Err(error) = append_field_text(
                                    &mut field_value,
                                    text,
                                    limits.max_field_bytes,
                                ) {
                                    return Some(Err(error));
                                }
                            }
                            Err(error) => return Some(Err(error)),
                        }
                    }
                }
                XmlEvent::End(end) => match handle_end(
                    end.name().as_ref(),
                    &mut in_row,
                    &mut field,
                    &mut field_value,
                    &mut values,
                    &mut self.rows,
                    &limits,
                ) {
                    Ok(RowEndAction::Continue) => {}
                    Ok(RowEndAction::FinishedDocument) => {
                        self.finished = true;
                        return None;
                    }
                    Ok(RowEndAction::YieldRow(row)) => return Some(Ok(row)),
                    Err(error) => {
                        if matches!(error, TransferError::TooManyRows) {
                            self.finished = true;
                        }
                        return Some(Err(error));
                    }
                },
                _ => {}
            }
        }
    }
}

enum RowEndAction {
    Continue,
    FinishedDocument,
    YieldRow(BTreeMap<String, String>),
}

fn handle_start(
    start: &BytesStart<'_>,
    in_row: &mut bool,
    values: &mut BTreeMap<String, String>,
    field: &mut Option<String>,
    field_value: &mut String,
) -> Result<(), TransferError> {
    let name = start.name();
    match name.as_ref() {
        "rows" | "document" => Ok(()),
        "row" => {
            if *in_row {
                return Err(TransferError::InvalidXml(
                    "nested <row> elements are not supported".to_owned(),
                ));
            }
            *in_row = true;
            values.clear();
            Ok(())
        }
        "field" if *in_row => {
            if field.is_some() {
                return Err(TransferError::InvalidXml(
                    "nested <field> elements are not supported".to_owned(),
                ));
            }
            let name = field_name(start)?;
            if values.contains_key(&name) {
                return Err(TransferError::DuplicateHeader(name));
            }
            *field = Some(name);
            field_value.clear();
            Ok(())
        }
        other => Err(TransferError::InvalidXml(format!(
            "unexpected element `<{}>`",
            other
        ))),
    }
}

fn handle_empty_field(
    empty: &BytesStart<'_>,
    in_row: bool,
    values: &mut BTreeMap<String, String>,
) -> Result<(), TransferError> {
    if empty.name().as_ref() == "field" && in_row {
        let name = field_name(empty)?;
        if values.insert(name.clone(), String::new()).is_some() {
            return Err(TransferError::DuplicateHeader(name));
        }
    }
    Ok(())
}

fn handle_end(
    name: &str,
    in_row: &mut bool,
    field: &mut Option<String>,
    field_value: &mut String,
    values: &mut BTreeMap<String, String>,
    rows: &mut usize,
    limits: &TransferLimits,
) -> Result<RowEndAction, TransferError> {
    match name {
        "field" if *in_row => {
            let Some(name) = field.take() else {
                return Err(TransferError::InvalidXml(
                    "unexpected `</field>`".to_owned(),
                ));
            };
            if field_value.len() > limits.max_field_bytes {
                return Err(TransferError::FieldTooLarge {
                    limit: limits.max_field_bytes,
                });
            }
            values.insert(name, std::mem::take(field_value));
            if values.len() > limits.max_columns {
                return Err(TransferError::TooManyColumns(values.len()));
            }
            Ok(RowEndAction::Continue)
        }
        "row" if *in_row => {
            *rows = rows.saturating_add(1);
            if *rows > limits.max_rows {
                return Err(TransferError::TooManyRows);
            }
            Ok(RowEndAction::YieldRow(std::mem::take(values)))
        }
        "rows" | "document" => Ok(RowEndAction::FinishedDocument),
        _ => Ok(RowEndAction::Continue),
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
