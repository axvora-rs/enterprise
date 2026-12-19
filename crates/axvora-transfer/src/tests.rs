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
