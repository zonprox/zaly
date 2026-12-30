//! Bounded spreadsheet parser for `.xlsx`, `.xls`, `.ods`, `.xlsb`, `.csv`, and `.tsv`.
//!
//! Security invariants:
//! - Any payload with ZIP magic bytes is validated through `zip_guard::validate_zip_archive`
//!   BEFORE invoking any workbook reader, regardless of filename extension.
//! - `.xlsx` and `.xlsb` stream cells via `worksheet_cells_reader` in O(1) memory (never
//!   materializing sparse `Range<Data>` grids); `.ods` streams bounded `content.xml` via
//!   `roxmltree`; `.xls` caps `XlsOptions::max_cells`.

use std::io::Cursor;

use calamine::{Data, DataRef, Reader, Xls, XlsOptions, Xlsb, Xlsx, XlsxError};
use zalo_domain::model::{
    DocumentPreviewError, DocumentSheet, MAX_SPREADSHEET_COLS, MAX_SPREADSHEET_ROWS,
    MAX_SPREADSHEET_SHEETS, MAX_TEXT_PREVIEW_CHARS, MAX_XML_NODES, ParsedDocument,
};

use super::zip_guard;
use super::{map_roxml_error, validate_xml_depth};

const MAX_LEGACY_WORKBOOK_CELLS: usize = 32_768;
const MAX_SPREADSHEET_CELL_CHARS: usize = 4_096;
const MAX_WORKBOOK_TEXT_CHARS: usize = MAX_TEXT_PREVIEW_CHARS;
const MAX_LEGACY_XLS_SST_BYTES: usize = 2 * 1024 * 1024;
const MAX_LEGACY_XLS_EST_MATERIALIZED_BYTES: usize = 16 * 1024 * 1024;

fn has_zip_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

/// Parse spreadsheet bytes into bounded sheets with explicit row/col/sheet truncation metadata.
pub fn parse_spreadsheet(
    bytes: &[u8],
    file_name: &str,
) -> Result<ParsedDocument, DocumentPreviewError> {
    let is_zip = has_zip_magic(bytes);
    if is_zip {
        // Always pre-validate ZIP containers before any workbook reader, even if the filename
        // claims `.xls` or `.csv` (prevents extension-spoofed zip-bomb bypasses).
        zip_guard::validate_zip_archive(bytes)?;
    }

    let ext = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_name)
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();

    if !is_zip && matches!(ext.as_str(), "csv" | "tsv") {
        return parse_delimited(bytes, file_name, ext == "tsv");
    }

    if !is_zip && ext == "xls" {
        validate_legacy_xls_before_open(bytes)?;
        let mut opts = XlsOptions::default();
        opts.max_cells = MAX_LEGACY_WORKBOOK_CELLS;
        let mut workbook =
            Xls::new_with_options(Cursor::new(bytes), opts).map_err(|e| map_xls_error(&e))?;
        return extract_workbook_sheets(&mut workbook);
    }

    if !is_zip {
        // Non-ZIP OOXML/ODS files are invalid archives; validate_zip_archive yields InvalidZip.
        zip_guard::validate_zip_archive(bytes)?;
    }

    match detect_zip_spreadsheet_kind(bytes, &ext)? {
        ZipSpreadsheetKind::Xlsx => parse_xlsx_streaming(bytes),
        ZipSpreadsheetKind::Xlsb => parse_xlsb_streaming(bytes),
        ZipSpreadsheetKind::Ods => parse_ods_bounded(bytes),
    }
}

#[derive(Clone, Copy)]
enum ZipSpreadsheetKind {
    Xlsx,
    Xlsb,
    Ods,
}

fn detect_zip_spreadsheet_kind(
    bytes: &[u8],
    ext: &str,
) -> Result<ZipSpreadsheetKind, DocumentPreviewError> {
    let archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| DocumentPreviewError::InvalidZip(e.to_string()))?;
    let mut has_xlsb = false;
    let mut has_ods = false;
    let mut has_xlsx = false;
    for res in archive.file_names() {
        let name = res.map_err(|e| DocumentPreviewError::InvalidZip(e.to_string()))?;
        if name.eq_ignore_ascii_case("xl/workbook.bin") {
            has_xlsb = true;
        } else if name.eq_ignore_ascii_case("content.xml") {
            has_ods = true;
        } else if name.eq_ignore_ascii_case("xl/workbook.xml") {
            has_xlsx = true;
        }
    }
    if has_xlsb {
        return Ok(ZipSpreadsheetKind::Xlsb);
    }
    if has_ods && !has_xlsx {
        return Ok(ZipSpreadsheetKind::Ods);
    }
    if has_xlsx {
        return Ok(ZipSpreadsheetKind::Xlsx);
    }
    match ext {
        "xlsb" => Ok(ZipSpreadsheetKind::Xlsb),
        "ods" => Ok(ZipSpreadsheetKind::Ods),
        _ => Ok(ZipSpreadsheetKind::Xlsx),
    }
}

fn parse_xlsx_streaming(bytes: &[u8]) -> Result<ParsedDocument, DocumentPreviewError> {
    let mut workbook: Xlsx<_> =
        Xlsx::new(Cursor::new(bytes)).map_err(|e| map_display_calamine_error(&e.to_string()))?;
    let sheet_names = workbook.sheet_names().to_vec();
    let truncated_sheets = sheet_names.len() > MAX_SPREADSHEET_SHEETS;
    let mut sheets = Vec::with_capacity(sheet_names.len().min(MAX_SPREADSHEET_SHEETS));

    let mut remaining_chars = MAX_WORKBOOK_TEXT_CHARS;

    for name in sheet_names.into_iter().take(MAX_SPREADSHEET_SHEETS) {
        let mut reader = match workbook.worksheet_cells_reader(&name) {
            Ok(reader) => reader,
            Err(XlsxError::NotAWorksheet(_)) => {
                sheets.push(empty_sheet(name));
                continue;
            }
            Err(e) => return Err(map_display_calamine_error(&e.to_string())),
        };

        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut total_rows: usize = 0;
        let mut total_cols: usize = 0;

        while let Some(cell) = reader
            .next_cell()
            .map_err(|e| map_display_calamine_error(&e.to_string()))?
        {
            let val = cell.get_value();
            if matches!(val, DataRef::Empty) {
                continue;
            }
            let (row_u32, col_u32) = cell.get_position();
            let r = row_u32 as usize;
            let c = col_u32 as usize;
            total_rows = total_rows.max(r + 1);
            total_cols = total_cols.max(c + 1);
            if r < MAX_SPREADSHEET_ROWS && c < MAX_SPREADSHEET_COLS && remaining_chars > 0 {
                let text = format_data_ref_bounded(val, &mut remaining_chars);
                set_bounded_cell(&mut grid, r, c, text);
            }
        }

        sheets.push(finalize_bounded_sheet(name, grid, total_rows, total_cols));
    }

    Ok(ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    })
}

fn parse_xlsb_streaming(bytes: &[u8]) -> Result<ParsedDocument, DocumentPreviewError> {
    let mut workbook: Xlsb<_> =
        Xlsb::new(Cursor::new(bytes)).map_err(|e| map_display_calamine_error(&e.to_string()))?;
    let sheet_names = workbook.sheet_names().to_vec();
    let truncated_sheets = sheet_names.len() > MAX_SPREADSHEET_SHEETS;
    let mut sheets = Vec::with_capacity(sheet_names.len().min(MAX_SPREADSHEET_SHEETS));

    let mut remaining_chars = MAX_WORKBOOK_TEXT_CHARS;

    for name in sheet_names.into_iter().take(MAX_SPREADSHEET_SHEETS) {
        let mut reader = workbook
            .worksheet_cells_reader(&name)
            .map_err(|e| map_display_calamine_error(&e.to_string()))?;

        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut total_rows: usize = 0;
        let mut total_cols: usize = 0;

        while let Some(cell) = reader
            .next_cell()
            .map_err(|e| map_display_calamine_error(&e.to_string()))?
        {
            let val = cell.get_value();
            if matches!(val, DataRef::Empty) {
                continue;
            }
            let (row_u32, col_u32) = cell.get_position();
            let r = row_u32 as usize;
            let c = col_u32 as usize;
            total_rows = total_rows.max(r + 1);
            total_cols = total_cols.max(c + 1);
            if r < MAX_SPREADSHEET_ROWS && c < MAX_SPREADSHEET_COLS && remaining_chars > 0 {
                let text = format_data_ref_bounded(val, &mut remaining_chars);
                set_bounded_cell(&mut grid, r, c, text);
            }
        }

        sheets.push(finalize_bounded_sheet(name, grid, total_rows, total_cols));
    }

    Ok(ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    })
}

fn parse_ods_bounded(bytes: &[u8]) -> Result<ParsedDocument, DocumentPreviewError> {
    let content_xml = zip_guard::read_zip_entry_bounded(bytes, "content.xml")?;
    let xml_str = std::str::from_utf8(&content_xml)
        .map_err(|_| DocumentPreviewError::Parse("ODS content.xml is not valid UTF-8".into()))?;
    let xml_str = xml_str.strip_prefix('\u{FEFF}').unwrap_or(xml_str);
    let doc = roxmltree::Document::parse_with_options(
        xml_str,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .map_err(map_roxml_error)?;
    validate_xml_depth(&doc)?;

    let mut sheets = Vec::new();
    let mut table_count: usize = 0;
    let mut truncated_sheets = false;
    let mut remaining_chars = MAX_WORKBOOK_TEXT_CHARS;

    for table in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "table")
    {
        table_count += 1;
        if table_count > MAX_SPREADSHEET_SHEETS {
            truncated_sheets = true;
            break;
        }
        let name = table
            .attributes()
            .find(|a| a.name() == "name")
            .map(|a| a.value().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Sheet{table_count}"));

        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut total_rows: usize = 0;
        let mut total_cols: usize = 0;
        let mut row_idx: usize = 0;

        for row_node in collect_ods_rows(table) {
            let row_repeat = attr_repeat(row_node, "number-rows-repeated");
            let mut col_idx: usize = 0;

            for cell_node in row_node.children().filter(|n| {
                n.is_element() && matches!(n.tag_name().name(), "table-cell" | "covered-table-cell")
            }) {
                let col_repeat = attr_repeat(cell_node, "number-columns-repeated");
                if cell_node.tag_name().name() == "table-cell" {
                    let val = extract_ods_cell_text(cell_node);
                    if !val.is_empty() {
                        let end_row = row_idx.saturating_add(row_repeat);
                        let end_col = col_idx.saturating_add(col_repeat);
                        total_rows = total_rows.max(end_row);
                        total_cols = total_cols.max(end_col);

                        let row_limit = end_row.min(MAX_SPREADSHEET_ROWS);
                        let col_limit = end_col.min(MAX_SPREADSHEET_COLS);
                        'ods_fill: for rr in row_idx..row_limit {
                            for cc in col_idx..col_limit {
                                if remaining_chars == 0 {
                                    break 'ods_fill;
                                }
                                let bounded = take_cell_with_budget(&val, &mut remaining_chars);
                                set_bounded_cell(&mut grid, rr, cc, bounded);
                            }
                        }
                    }
                }
                col_idx = col_idx.saturating_add(col_repeat);
            }
            row_idx = row_idx.saturating_add(row_repeat);
        }

        sheets.push(finalize_bounded_sheet(name, grid, total_rows, total_cols));
    }

    Ok(ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    })
}

fn collect_ods_rows<'a, 'input>(
    table: roxmltree::Node<'a, 'input>,
) -> Vec<roxmltree::Node<'a, 'input>> {
    let mut rows = Vec::new();
    for child in table.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "table-row" => rows.push(child),
            "table-header-rows" | "table-row-group" | "table-rows" => {
                for nested in child
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "table-row")
                {
                    rows.push(nested);
                }
            }
            _ => {}
        }
    }
    rows
}

fn attr_repeat(node: roxmltree::Node<'_, '_>, name: &str) -> usize {
    node.attributes()
        .find(|a| a.name() == name)
        .and_then(|a| a.value().parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(1)
}

fn extract_ods_cell_text(cell: roxmltree::Node<'_, '_>) -> String {
    let mut paragraphs = Vec::new();
    let mut total_chars = 0usize;
    for p in cell
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "p")
    {
        if total_chars >= MAX_SPREADSHEET_CELL_CHARS {
            break;
        }
        let mut s = String::new();
        for desc in p.descendants().filter(|d| d.is_text()) {
            if let Some(t) = desc.text() {
                let rem = MAX_SPREADSHEET_CELL_CHARS.saturating_sub(total_chars);
                if rem == 0 {
                    break;
                }
                let cut = truncate_cell_text(t, rem);
                total_chars += cut.chars().count();
                s.push_str(&cut);
            }
        }
        paragraphs.push(s);
        total_chars = total_chars.saturating_add(1);
    }
    if !paragraphs.is_empty() {
        return truncate_cell_text(&paragraphs.join("\n"), MAX_SPREADSHEET_CELL_CHARS);
    }
    for attr_name in ["string-value", "value", "date-value", "boolean-value"] {
        if let Some(v) = cell
            .attributes()
            .find(|a| a.name() == attr_name)
            .map(|a| a.value())
            .filter(|v| !v.is_empty())
        {
            return truncate_cell_text(v, MAX_SPREADSHEET_CELL_CHARS);
        }
    }
    String::new()
}

fn set_bounded_cell(grid: &mut Vec<Vec<String>>, row: usize, col: usize, mut val: String) {
    if row >= MAX_SPREADSHEET_ROWS || col >= MAX_SPREADSHEET_COLS {
        return;
    }
    truncate_owned_cell(&mut val, MAX_SPREADSHEET_CELL_CHARS);
    if grid.len() <= row {
        grid.resize_with(row + 1, Vec::new);
    }
    if grid[row].len() <= col {
        grid[row].resize(col + 1, String::new());
    }
    grid[row][col] = val;
}

fn finalize_bounded_sheet(
    name: String,
    mut grid: Vec<Vec<String>>,
    total_rows: usize,
    total_cols: usize,
) -> DocumentSheet {
    let display_rows = total_rows.min(MAX_SPREADSHEET_ROWS);
    let display_cols = total_cols.min(MAX_SPREADSHEET_COLS);
    if grid.len() < display_rows {
        grid.resize_with(display_rows, Vec::new);
    }
    for row in &mut grid {
        if row.len() < display_cols {
            row.resize(display_cols, String::new());
        }
    }
    DocumentSheet {
        name,
        rows: grid,
        total_rows,
        total_cols,
        truncated_rows: total_rows > MAX_SPREADSHEET_ROWS,
        truncated_cols: total_cols > MAX_SPREADSHEET_COLS,
    }
}

fn empty_sheet(name: String) -> DocumentSheet {
    DocumentSheet {
        name,
        rows: Vec::new(),
        total_rows: 0,
        total_cols: 0,
        truncated_rows: false,
        truncated_cols: false,
    }
}

fn extract_workbook_sheets<R: Reader<Cursor<T>>, T: AsRef<[u8]>>(
    workbook: &mut R,
) -> Result<ParsedDocument, DocumentPreviewError>
where
    R::Error: std::fmt::Display,
{
    let sheet_names = workbook.sheet_names().to_vec();
    let truncated_sheets = sheet_names.len() > MAX_SPREADSHEET_SHEETS;
    let mut sheets = Vec::with_capacity(sheet_names.len().min(MAX_SPREADSHEET_SHEETS));
    let mut remaining_chars = MAX_WORKBOOK_TEXT_CHARS;

    for name in sheet_names.into_iter().take(MAX_SPREADSHEET_SHEETS) {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|e| map_display_calamine_error(&e.to_string()))?;
        let (total_rows, total_cols) = range.get_size();
        let truncated_rows = total_rows > MAX_SPREADSHEET_ROWS;
        let truncated_cols = total_cols > MAX_SPREADSHEET_COLS;

        let mut rows = Vec::with_capacity(total_rows.min(MAX_SPREADSHEET_ROWS));
        for row in range.rows().take(MAX_SPREADSHEET_ROWS) {
            let formatted: Vec<String> = row
                .iter()
                .take(MAX_SPREADSHEET_COLS)
                .map(|c| format_cell_bounded(c, &mut remaining_chars))
                .collect();
            rows.push(formatted);
        }

        sheets.push(DocumentSheet {
            name,
            rows,
            total_rows,
            total_cols,
            truncated_rows,
            truncated_cols,
        });
    }

    Ok(ParsedDocument::Spreadsheet {
        sheets,
        truncated_sheets,
    })
}

fn parse_delimited(
    bytes: &[u8],
    file_name: &str,
    is_tsv: bool,
) -> Result<ParsedDocument, DocumentPreviewError> {
    let text = decode_delimited_text(bytes)?;
    let delimiter = if is_tsv { b'\t' } else { b',' };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .has_headers(false)
        .from_reader(text.as_bytes());

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows: usize = 0;
    let mut total_cols: usize = 0;
    let mut truncated_rows = false;
    let mut truncated_cols = false;
    let mut remaining_chars = MAX_WORKBOOK_TEXT_CHARS;

    for result in reader.records() {
        let record = result.map_err(|e| DocumentPreviewError::Parse(e.to_string()))?;
        total_rows += 1;
        let cols = record.len();
        total_cols = total_cols.max(cols);
        if cols > MAX_SPREADSHEET_COLS {
            truncated_cols = true;
        }
        if rows.len() < MAX_SPREADSHEET_ROWS {
            let cells: Vec<String> = record
                .iter()
                .take(MAX_SPREADSHEET_COLS)
                .map(|c| take_cell_with_budget(c, &mut remaining_chars))
                .collect();
            rows.push(cells);
        } else {
            truncated_rows = true;
        }
    }

    let display_cols = total_cols.min(MAX_SPREADSHEET_COLS);
    for row in &mut rows {
        if row.len() < display_cols {
            row.resize(display_cols, String::new());
        }
    }

    let sheet_name = file_name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Sheet1")
        .to_string();

    Ok(ParsedDocument::Spreadsheet {
        sheets: vec![DocumentSheet {
            name: sheet_name,
            rows,
            total_rows,
            total_cols,
            truncated_rows,
            truncated_cols,
        }],
        truncated_sheets: false,
    })
}

fn decode_delimited_text(bytes: &[u8]) -> Result<String, DocumentPreviewError> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16_pairs(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16_pairs(&bytes[2..], false);
    }
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if stripped.contains(&0) {
        return Err(DocumentPreviewError::Parse(
            "binary NUL bytes in delimited spreadsheet".into(),
        ));
    }
    std::str::from_utf8(stripped)
        .map(ToString::to_string)
        .map_err(|_| DocumentPreviewError::Parse("spreadsheet text is not valid UTF-8".into()))
}

fn decode_utf16_pairs(bytes: &[u8], little_endian: bool) -> Result<String, DocumentPreviewError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(DocumentPreviewError::Parse(
            "invalid UTF-16 byte length".into(),
        ));
    }
    let (chunks, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = chunks
        .iter()
        .map(|c| {
            if little_endian {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        })
        .collect();
    String::from_utf16(&units)
        .map_err(|_| DocumentPreviewError::Parse("invalid UTF-16 sequence".into()))
}

fn format_float(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v >= i64::MIN as f64 && v <= i64::MAX as f64 {
        format!("{}", v as i64)
    } else {
        v.to_string()
    }
}

fn truncate_cell_text(s: &str, max_chars: usize) -> String {
    if max_chars == 0 || s.is_empty() {
        return String::new();
    }
    let mut byte_end = s.len();
    for (count, (idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            byte_end = idx;
            break;
        }
    }
    s[..byte_end].to_string()
}

fn truncate_owned_cell(s: &mut String, max_chars: usize) {
    if let Some((idx, _)) = s.char_indices().nth(max_chars) {
        s.truncate(idx);
    }
}

fn take_cell_with_budget(s: &str, remaining_chars: &mut usize) -> String {
    if *remaining_chars == 0 || s.is_empty() {
        return String::new();
    }
    let limit = MAX_SPREADSHEET_CELL_CHARS.min(*remaining_chars);
    let cut = truncate_cell_text(s, limit);
    let used = cut.chars().count();
    *remaining_chars = remaining_chars.saturating_sub(used);
    cut
}

fn format_cell_bounded(cell: &Data, remaining_chars: &mut usize) -> String {
    if *remaining_chars == 0 {
        return String::new();
    }
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => take_cell_with_budget(s, remaining_chars),
        Data::Int(v) => take_cell_with_budget(&v.to_string(), remaining_chars),
        Data::Float(v) => take_cell_with_budget(&format_float(*v), remaining_chars),
        Data::Bool(b) => take_cell_with_budget(if *b { "TRUE" } else { "FALSE" }, remaining_chars),
        Data::DateTime(dt) => take_cell_with_budget(&dt.to_string(), remaining_chars),
        Data::DateTimeIso(s) | Data::DurationIso(s) => take_cell_with_budget(s, remaining_chars),
        Data::Error(e) => take_cell_with_budget(&e.to_string(), remaining_chars),
    }
}

fn format_data_ref_bounded(cell: &DataRef<'_>, remaining_chars: &mut usize) -> String {
    if *remaining_chars == 0 {
        return String::new();
    }
    match cell {
        DataRef::Empty => String::new(),
        DataRef::String(s) => take_cell_with_budget(s, remaining_chars),
        DataRef::SharedString(s) => take_cell_with_budget(s, remaining_chars),
        DataRef::Int(v) => take_cell_with_budget(&v.to_string(), remaining_chars),
        DataRef::Float(v) => take_cell_with_budget(&format_float(*v), remaining_chars),
        DataRef::Bool(b) => {
            take_cell_with_budget(if *b { "TRUE" } else { "FALSE" }, remaining_chars)
        }
        DataRef::DateTime(dt) => take_cell_with_budget(&dt.to_string(), remaining_chars),
        DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => {
            take_cell_with_budget(s, remaining_chars)
        }
        DataRef::Error(e) => take_cell_with_budget(&e.to_string(), remaining_chars),
    }
}

fn validate_legacy_xls_before_open(bytes: &[u8]) -> Result<(), DocumentPreviewError> {
    let owned_stream = extract_ole2_workbook_stream(bytes);
    let stream = owned_stream.as_deref().unwrap_or(bytes);
    let mut pos = 0usize;
    let mut sst_total_bytes = 0usize;
    let mut max_sst_entry_bytes = 0usize;
    let mut label_sst_count = 0usize;
    let mut in_sst = false;

    while pos + 4 <= stream.len() {
        let rec_id = u16::from_le_bytes([stream[pos], stream[pos + 1]]);
        let rec_len = u16::from_le_bytes([stream[pos + 2], stream[pos + 3]]) as usize;
        pos += 4;
        if pos + rec_len > stream.len() {
            break;
        }
        let rec = &stream[pos..pos + rec_len];
        pos += rec_len;

        match rec_id {
            0x00FC => {
                in_sst = true;
                sst_total_bytes = sst_total_bytes.saturating_add(rec_len);
                if sst_total_bytes > MAX_LEGACY_XLS_SST_BYTES {
                    return Err(DocumentPreviewError::Parse(
                        "legacy .xls shared string table exceeds size limit".into(),
                    ));
                }
                if rec.len() >= 11 {
                    let cst_unique = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
                    if cst_unique as usize > MAX_LEGACY_WORKBOOK_CELLS * 2 {
                        return Err(DocumentPreviewError::Parse(
                            "legacy .xls shared string count exceeds limit".into(),
                        ));
                    }
                    let cch = u16::from_le_bytes([rec[8], rec[9]]) as usize;
                    let flags = rec[10];
                    let char_bytes = if (flags & 0x01) != 0 { 2 } else { 1 };
                    max_sst_entry_bytes = max_sst_entry_bytes.max(cch.saturating_mul(char_bytes));
                }
            }
            0x003C if in_sst => {
                sst_total_bytes = sst_total_bytes.saturating_add(rec_len);
                if sst_total_bytes > MAX_LEGACY_XLS_SST_BYTES {
                    return Err(DocumentPreviewError::Parse(
                        "legacy .xls shared string table exceeds size limit".into(),
                    ));
                }
            }
            0x00FD => {
                in_sst = false;
                label_sst_count += 1;
                if label_sst_count > MAX_LEGACY_WORKBOOK_CELLS {
                    return Err(DocumentPreviewError::Parse(
                        "legacy .xls cell count exceeds limit".into(),
                    ));
                }
            }
            _ => {
                in_sst = false;
            }
        }
    }

    let worst_est = (label_sst_count as u64)
        .saturating_mul((max_sst_entry_bytes.max(sst_total_bytes.min(65_536))) as u64);
    if (max_sst_entry_bytes > MAX_SPREADSHEET_CELL_CHARS * 4 && label_sst_count > 128)
        || (label_sst_count > 512 && worst_est > MAX_LEGACY_XLS_EST_MATERIALIZED_BYTES as u64)
    {
        return Err(DocumentPreviewError::Parse(
            "legacy .xls shared string amplification exceeds memory budget".into(),
        ));
    }
    Ok(())
}

fn extract_ole2_workbook_stream(bytes: &[u8]) -> Option<Vec<u8>> {
    const END_OF_CHAIN: u32 = 0xFFFF_FFFE;
    if !bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) || bytes.len() < 512 {
        return None;
    }
    let sector_shift = u16::from_le_bytes([bytes[30], bytes[31]]);
    if !(9..=12).contains(&sector_shift) {
        return None;
    }
    let sector_size = 1usize << sector_shift;
    let first_dir_sector = u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]);
    let read_sector = |sec: u32| -> Option<&[u8]> {
        let start = 512usize.checked_add((sec as usize).checked_mul(sector_size)?)?;
        let end = start.checked_add(sector_size)?;
        bytes.get(start..end)
    };

    // Build FAT from up to 109 DIFAT entries in header (offsets 76..512).
    let mut fat: Vec<u32> = Vec::new();
    for difat_idx in 0..109 {
        let off = 76 + difat_idx * 4;
        let fat_sec =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
        if fat_sec >= 0xFFFF_FFFC {
            break;
        }
        let sec_bytes = read_sector(fat_sec)?;
        for chunk in sec_bytes.as_chunks::<4>().0 {
            fat.push(u32::from_le_bytes(*chunk));
        }
        if fat.len() > 262_144 {
            break;
        }
    }

    let read_chain = |start_sec: u32, max_bytes: usize| -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut cur = start_sec;
        let mut steps = 0usize;
        let max_steps = (bytes.len() / sector_size) + 2;
        while cur != END_OF_CHAIN && cur < 0xFFFF_FFFA {
            if steps >= max_steps || out.len() >= max_bytes {
                break;
            }
            let sec = read_sector(cur)?;
            let take = (max_bytes - out.len()).min(sec.len());
            out.extend_from_slice(&sec[..take]);
            cur = *fat.get(cur as usize)?;
            steps += 1;
        }
        Some(out)
    };

    let dir_bytes = read_chain(first_dir_sector, 256 * 1024)?;
    for entry in dir_bytes.as_chunks::<128>().0 {
        let obj_type = entry[66];
        if obj_type != 2 {
            continue; // only stream objects
        }
        let name_len = (u16::from_le_bytes([entry[64], entry[65]]) as usize).min(64);
        if name_len < 2 {
            continue;
        }
        let units: Vec<u16> = entry[..name_len - 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let name = String::from_utf16_lossy(&units);
        if name.eq_ignore_ascii_case("Workbook") || name.eq_ignore_ascii_case("Book") {
            let start_sec = u32::from_le_bytes([entry[116], entry[117], entry[118], entry[119]]);
            let stream_len =
                u32::from_le_bytes([entry[120], entry[121], entry[122], entry[123]]) as usize;
            let capped = stream_len.min(bytes.len());
            return read_chain(start_sec, capped);
        }
    }
    None
}

fn map_xls_error(err: &calamine::XlsError) -> DocumentPreviewError {
    map_display_calamine_error(&err.to_string())
}

fn map_display_calamine_error(msg: &str) -> DocumentPreviewError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("password") || lower.contains("encrypt") {
        DocumentPreviewError::EncryptedOrUnsupported(msg.to_string())
    } else {
        DocumentPreviewError::Parse(msg.to_string())
    }
}

#[cfg(test)]
mod tests;
