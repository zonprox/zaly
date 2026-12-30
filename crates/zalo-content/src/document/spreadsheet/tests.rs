use std::io::{Cursor, Write};

use super::*;
use zalo_domain::model::MAX_OOXML_ENTRY_BYTES;
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

fn build_xlsx_from_sheet_xml(sheet_xml: &str) -> Vec<u8> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;

    let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let wb = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (path, body) in [
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("xl/_rels/workbook.xml.rels", wb_rels),
            ("xl/workbook.xml", wb),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ] {
            w.start_file(path, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_minimal_xlsx(rows: usize, cols: usize) -> Vec<u8> {
    let mut sheet_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for r in 1..=rows {
        sheet_xml.push_str(&format!(r#"<row r="{r}">"#));
        for c in 0..cols {
            let col_name = col_label(c);
            sheet_xml.push_str(&format!(
                r#"<c r="{col_name}{r}" t="inlineStr"><is><t>R{r}C{c}</t></is></c>"#
            ));
        }
        sheet_xml.push_str("</row>");
    }
    sheet_xml.push_str("</sheetData></worksheet>");
    build_xlsx_from_sheet_xml(&sheet_xml)
}

fn col_label(mut idx: usize) -> String {
    let mut out = String::new();
    loop {
        let rem = idx % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    out
}

#[test]
fn csv_truncates_at_100_rows_and_30_cols_with_accurate_metadata() {
    let mut csv_data = String::new();
    for r in 0..120 {
        let row: Vec<String> = (0..35).map(|c| format!("r{r}c{c}")).collect();
        csv_data.push_str(&row.join(","));
        csv_data.push('\n');
    }
    let parsed = parse_spreadsheet(csv_data.as_bytes(), "metrics.csv").unwrap();
    let ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    } = parsed
    else {
        panic!("expected Spreadsheet");
    };
    assert!(!truncated_sheets);
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].total_rows, 120);
    assert_eq!(sheets[0].total_cols, 35);
    assert!(sheets[0].truncated_rows);
    assert!(sheets[0].truncated_cols);
    assert_eq!(sheets[0].rows.len(), MAX_SPREADSHEET_ROWS);
    assert_eq!(sheets[0].rows[0].len(), MAX_SPREADSHEET_COLS);
    assert_eq!(sheets[0].rows[0][0], "r0c0");
}

#[test]
fn xlsx_parses_and_truncates_rows_and_cols() {
    let bytes = build_minimal_xlsx(105, 34);
    let parsed = parse_spreadsheet(&bytes, "report.xlsx").unwrap();
    let ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    } = parsed
    else {
        panic!("expected Spreadsheet");
    };
    assert!(!truncated_sheets);
    assert_eq!(sheets.len(), 1);
    assert_eq!(sheets[0].name, "Data");
    assert_eq!(sheets[0].total_rows, 105);
    assert_eq!(sheets[0].total_cols, 34);
    assert!(sheets[0].truncated_rows);
    assert!(sheets[0].truncated_cols);
    assert_eq!(sheets[0].rows.len(), MAX_SPREADSHEET_ROWS);
    assert_eq!(sheets[0].rows[0].len(), MAX_SPREADSHEET_COLS);
}

#[test]
fn sparse_xlsx_with_a1_and_xfd6000_streams_without_oom() {
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:XFD6000"/>
  <sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Origin</t></is></c></row>
<row r="6000"><c r="XFD6000" t="inlineStr"><is><t>FarCorner</t></is></c></row>
  </sheetData>
</worksheet>"#;
    let bytes = build_xlsx_from_sheet_xml(sheet_xml);
    let parsed = parse_spreadsheet(&bytes, "sparse.xlsx").unwrap();
    let ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    } = parsed
    else {
        panic!("expected Spreadsheet");
    };
    assert!(!truncated_sheets);
    assert_eq!(sheets.len(), 1);
    let sheet = &sheets[0];
    assert!(sheet.rows.len() <= MAX_SPREADSHEET_ROWS);
    assert!(sheet.rows.iter().all(|r| r.len() <= MAX_SPREADSHEET_COLS));
    assert!(sheet.total_rows >= 6000);
    assert!(sheet.total_cols >= 16384);
    assert!(sheet.truncated_rows);
    assert!(sheet.truncated_cols);
    assert_eq!(sheet.rows[0][0], "Origin");
}

#[test]
fn sparse_ods_with_huge_repeats_stays_bounded() {
    let content_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body><office:spreadsheet>
<table:table table:name="SparseOds">
  <table:table-row><table:table-cell office:value-type="string"><text:p>Hello</text:p></table:table-cell></table:table-row>
  <table:table-row table:number-rows-repeated="5999">
    <table:table-cell table:number-columns-repeated="16383"/>
    <table:table-cell office:value-type="string"><text:p>Edge</text:p></table:table-cell>
  </table:table-row>
</table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#;
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        w.start_file("content.xml", opts).unwrap();
        w.write_all(content_xml.as_bytes()).unwrap();
        w.finish().unwrap();
    }
    let parsed = parse_spreadsheet(&cursor.into_inner(), "sparse.ods").unwrap();
    let ParsedDocument::Spreadsheet { sheets, .. } = parsed else {
        panic!("expected Spreadsheet");
    };
    assert_eq!(sheets[0].name, "SparseOds");
    assert!(sheets[0].rows.len() <= MAX_SPREADSHEET_ROWS);
    assert!(sheets[0].rows[0].len() <= MAX_SPREADSHEET_COLS);
    assert!(sheets[0].total_rows >= 6000);
    assert!(sheets[0].total_cols >= 16384);
    assert!(sheets[0].truncated_rows);
    assert!(sheets[0].truncated_cols);
    assert_eq!(sheets[0].rows[0][0], "Hello");
}

#[test]
fn rejects_spoofed_xls_extension_containing_zip_bomb() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        w.start_file("xl/huge.xml", opts).unwrap();
        w.write_all(&vec![b'X'; MAX_OOXML_ENTRY_BYTES + 1024])
            .unwrap();
        w.finish().unwrap();
    }
    let bomb_bytes = cursor.into_inner();
    let err = parse_spreadsheet(&bomb_bytes, "fake_legacy.xls").unwrap_err();
    assert!(matches!(err, DocumentPreviewError::ZipBomb(_)));
}

#[test]
fn bounds_per_cell_length_and_cumulative_ods_repeat_text_budget() {
    let huge = "X".repeat(10_000);
    let content_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body><office:spreadsheet>
<table:table table:name="Amplified">
  <table:table-row table:number-rows-repeated="100">
    <table:table-cell table:number-columns-repeated="30" office:value-type="string"><text:p>{huge}</text:p></table:table-cell>
  </table:table-row>
</table:table>
  </office:spreadsheet></office:body>
</office:document-content>"#
    );
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        w.start_file("content.xml", opts).unwrap();
        w.write_all(content_xml.as_bytes()).unwrap();
        w.finish().unwrap();
    }
    let parsed = parse_spreadsheet(&cursor.into_inner(), "amplified.ods").unwrap();
    let ParsedDocument::Spreadsheet { sheets, .. } = parsed else {
        panic!("expected Spreadsheet");
    };
    let total_chars: usize = sheets[0]
        .rows
        .iter()
        .flat_map(|r| r.iter())
        .map(|c| c.chars().count())
        .sum();
    assert!(total_chars <= MAX_WORKBOOK_TEXT_CHARS);
    assert!(sheets[0].rows[0][0].chars().count() <= MAX_SPREADSHEET_CELL_CHARS);
}

#[test]
fn rejects_legacy_xls_sst_amplification_before_open() {
    let mut biff = Vec::new();
    // BIFF8 SST (0x00FC) with one 20,000-char string (exceeds MAX_SPREADSHEET_CELL_CHARS * 4).
    biff.extend_from_slice(&0x00FCu16.to_le_bytes());
    biff.extend_from_slice(&11u16.to_le_bytes());
    biff.extend_from_slice(&200u32.to_le_bytes()); // cstTotal
    biff.extend_from_slice(&1u32.to_le_bytes()); // cstUnique
    biff.extend_from_slice(&20_000u16.to_le_bytes()); // cch
    biff.push(0x01); // UTF-16LE -> 40,000 bytes per cell
    for _ in 0..200 {
        biff.extend_from_slice(&0x00FDu16.to_le_bytes());
        biff.extend_from_slice(&10u16.to_le_bytes());
        biff.extend_from_slice(&[0u8; 10]);
    }
    let err = parse_spreadsheet(&biff, "sst_bomb.xls").unwrap_err();
    assert!(matches!(err, DocumentPreviewError::Parse(_)));
}
