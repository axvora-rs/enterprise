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

#[test]
fn heading_markdown_is_escaped() {
    let markdown = Document::new("Report")
        .with_block(Block::paragraph("body"))
        .with_block(Block::Heading {
            level: 1,
            text: "*emphasis* and #tag".to_owned(),
        })
        .render(OutputFormat::Markdown)
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(markdown.contains("# \\*emphasis\\* and \\#tag"));
    assert!(!markdown.contains("# *emphasis*"));
}

#[test]
fn deserialized_heading_levels_are_clamped() {
    let high: Block = serde_json::from_value(json!({
        "type": "heading",
        "level": 99,
        "text": "Title",
    }))
    .unwrap_or_else(|error| panic!("{error}"));
    let low: Block = serde_json::from_value(json!({
        "type": "heading",
        "level": 0,
        "text": "Title",
    }))
    .unwrap_or_else(|error| panic!("{error}"));

    let document = Document::new("t").with_block(high).with_block(low);
    let markdown = document
        .render(OutputFormat::Markdown)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(markdown.matches("###### Title").count(), 1);
    assert_eq!(markdown.matches("\n# Title").count(), 1);

    let html = document
        .render(OutputFormat::Html)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(html.matches("<h6>Title</h6>").count(), 1);
    assert_eq!(html.matches("<h1>Title</h1>").count(), 1);
    assert!(!html.contains("<h99>"));
    assert!(!html.contains("<h0>"));
}

#[test]
fn resolved_values_are_escaped_in_headings() {
    let html = Document::new("Report")
        .with_value("name", "<script>")
        .with_block(Block::heading(2, "Hi {{name}}"))
        .render(OutputFormat::Html)
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(html.contains("<h2>Hi &lt;script&gt;</h2>"));
    assert!(!html.contains("<script>"));
}

#[test]
fn table_and_collection_bounds_fail_closed() {
    let wide = Document::new("Wide").with_block(Block::table(
        (0..MAX_TABLE_COLUMNS + 1)
            .map(|index| format!("c{index}"))
            .collect(),
        vec![],
    ));
    assert_eq!(
        wide.validate(),
        Err(DocumentError::TooManyTableColumns {
            count: MAX_TABLE_COLUMNS + 1,
            max: MAX_TABLE_COLUMNS,
        })
    );
    assert!(matches!(
        wide.render(OutputFormat::PlainText),
        Err(DocumentError::TooManyTableColumns { .. })
    ));

    let tall = Document::new("Tall").with_block(Block::table(
        vec!["c".to_owned()],
        (0..MAX_TABLE_ROWS + 1)
            .map(|index| vec![format!("r{index}")])
            .collect(),
    ));
    assert_eq!(
        tall.validate(),
        Err(DocumentError::TooManyTableRows {
            count: MAX_TABLE_ROWS + 1,
            max: MAX_TABLE_ROWS,
        })
    );

    let huge_cell = Document::new("Cell").with_block(Block::table(
        vec!["c".to_owned()],
        vec![vec!["x".repeat(MAX_TABLE_CELL_BYTES + 1)]],
    ));
    assert_eq!(
        huge_cell.validate(),
        Err(DocumentError::TableCellTooLarge {
            limit: MAX_TABLE_CELL_BYTES,
        })
    );

    let mut many_blocks = Document::new("Blocks");
    for _ in 0..MAX_DOCUMENT_BLOCKS + 1 {
        many_blocks = many_blocks.with_block(Block::paragraph("x"));
    }
    assert_eq!(
        many_blocks.validate(),
        Err(DocumentError::TooManyBlocks {
            count: MAX_DOCUMENT_BLOCKS + 1,
            max: MAX_DOCUMENT_BLOCKS,
        })
    );

    let mut many_values = Document::new("Values");
    for index in 0..MAX_DOCUMENT_VALUES + 1 {
        many_values = many_values.with_value(format!("v{index}"), "x");
    }
    assert_eq!(
        many_values.validate(),
        Err(DocumentError::TooManyValues {
            count: MAX_DOCUMENT_VALUES + 1,
            max: MAX_DOCUMENT_VALUES,
        })
    );

    let pairs = (0..MAX_KEY_VALUE_PAIRS + 1)
        .map(|index| (format!("k{index}"), "v".to_owned()))
        .collect();
    let many_pairs = Document::new("Pairs").with_block(Block::key_value(pairs));
    assert_eq!(
        many_pairs.validate(),
        Err(DocumentError::TooManyKeyValuePairs {
            count: MAX_KEY_VALUE_PAIRS + 1,
            max: MAX_KEY_VALUE_PAIRS,
        })
    );
}
