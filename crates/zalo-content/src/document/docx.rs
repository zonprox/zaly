//! Bounded WordprocessingML (`.docx`) parser extracting headings, styled runs, lists, and tables.

use std::collections::HashMap;

use zalo_domain::model::{
    DocumentPreviewError, DocxBlock, DocxRun, MAX_TEXT_PREVIEW_CHARS, MAX_XML_NODES, ParsedDocument,
};

use super::zip_guard;
use super::{map_roxml_error, validate_xml_depth};

const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const MAX_DOCX_TABLE_ROWS: usize = 100;
const MAX_DOCX_TABLE_COLS: usize = 30;
const MAX_DOCX_TABLE_CELLS: usize = 1_500;

/// Parse a `.docx` payload into structured blocks and bounded plain text.
pub fn parse_docx(bytes: &[u8]) -> Result<ParsedDocument, DocumentPreviewError> {
    if bytes.starts_with(&OLE2_MAGIC) {
        return Err(DocumentPreviewError::EncryptedOrUnsupported(
            "encrypted OOXML or legacy .doc binary format is not supported".into(),
        ));
    }

    let doc_xml = zip_guard::read_zip_entry_bounded(bytes, "word/document.xml")?;
    let xml_str = decode_utf8_xml(&doc_xml)?;
    let doc = parse_xml_strict(xml_str)?;
    validate_xml_depth(&doc)?;

    let numbering_formats = parse_numbering_formats(bytes);
    let mut blocks = Vec::new();
    let mut plain_text = String::new();
    let mut remaining_block_chars = MAX_TEXT_PREVIEW_CHARS;
    let mut remaining_plain_chars = MAX_TEXT_PREVIEW_CHARS;
    let mut truncated = false;
    let mut list_counters: HashMap<(String, String), usize> = HashMap::new();

    let body = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "body")
        .ok_or_else(|| DocumentPreviewError::Parse("missing Word document body".into()))?;

    for child in body.children().filter(|n| n.is_element()) {
        let mut pre_truncated = false;
        let candidate = match child.tag_name().name() {
            "p" => parse_paragraph(child, &numbering_formats, &mut list_counters),
            "tbl" => {
                let (rows, tbl_cut) = parse_table(child);
                pre_truncated = tbl_cut;
                if rows.is_empty() {
                    None
                } else {
                    let table_text = format_table_plain_text(&rows);
                    Some((DocxBlock::Table(rows), table_text))
                }
            }
            _ => None,
        };

        let Some((block, line_text)) = candidate else {
            if pre_truncated {
                truncated = true;
                break;
            }
            continue;
        };

        if remaining_block_chars == 0 {
            truncated = true;
            break;
        }

        let (bounded_block, consumed_chars, block_cut) =
            truncate_block(block, remaining_block_chars);
        remaining_block_chars = remaining_block_chars.saturating_sub(consumed_chars);
        if block_cut || pre_truncated {
            truncated = true;
        }
        if let Some(b) = bounded_block {
            blocks.push(b);
        }

        let plain_cut = append_block_text(&mut plain_text, &line_text, &mut remaining_plain_chars);
        if plain_cut {
            truncated = true;
        }

        if truncated {
            break;
        }
    }

    Ok(ParsedDocument::Docx {
        blocks,
        plain_text,
        truncated,
    })
}

fn truncate_block(block: DocxBlock, budget: usize) -> (Option<DocxBlock>, usize, bool) {
    if budget == 0 {
        return (None, 0, true);
    }
    match block {
        DocxBlock::Heading { level, text } => {
            let (cut, used, was_cut) = take_chars(&text, budget);
            if cut.is_empty() {
                (None, 0, was_cut)
            } else {
                (Some(DocxBlock::Heading { level, text: cut }), used, was_cut)
            }
        }
        DocxBlock::Paragraph(runs) => {
            let (out_runs, used, was_cut) = truncate_runs(runs, budget);
            if out_runs.is_empty() {
                (None, 0, was_cut)
            } else {
                (Some(DocxBlock::Paragraph(out_runs)), used, was_cut)
            }
        }
        DocxBlock::ListItem {
            ordered,
            index,
            runs,
        } => {
            let (out_runs, used, was_cut) = truncate_runs(runs, budget);
            if out_runs.is_empty() {
                (None, 0, was_cut)
            } else {
                (
                    Some(DocxBlock::ListItem {
                        ordered,
                        index,
                        runs: out_runs,
                    }),
                    used,
                    was_cut,
                )
            }
        }
        DocxBlock::Table(rows) => {
            let mut rem = budget;
            let mut out_rows = Vec::new();
            let mut total_cells = 0usize;
            let mut was_cut = false;
            'outer: for row in rows {
                if rem == 0 || out_rows.len() >= MAX_DOCX_TABLE_ROWS {
                    was_cut = true;
                    break;
                }
                let mut out_row = Vec::new();
                for cell in row {
                    if rem == 0
                        || out_row.len() >= MAX_DOCX_TABLE_COLS
                        || total_cells >= MAX_DOCX_TABLE_CELLS
                    {
                        was_cut = true;
                        break;
                    }
                    let (cut, used, cell_cut) = take_chars(&cell, rem);
                    rem = rem.saturating_sub(used);
                    out_row.push(cut);
                    total_cells += 1;
                    if cell_cut {
                        was_cut = true;
                        out_rows.push(out_row);
                        break 'outer;
                    }
                }
                if !out_row.is_empty() {
                    out_rows.push(out_row);
                }
                if total_cells >= MAX_DOCX_TABLE_CELLS {
                    was_cut = true;
                    break;
                }
            }
            let consumed = budget - rem;
            if out_rows.is_empty() {
                (None, 0, was_cut)
            } else {
                (Some(DocxBlock::Table(out_rows)), consumed, was_cut)
            }
        }
    }
}

fn truncate_runs(runs: Vec<DocxRun>, budget: usize) -> (Vec<DocxRun>, usize, bool) {
    let mut rem = budget;
    let mut out = Vec::new();
    let mut was_cut = false;
    for run in runs {
        if rem == 0 {
            if !run.text.is_empty() {
                was_cut = true;
            }
            break;
        }
        let (cut, used, run_cut) = take_chars(&run.text, rem);
        rem = rem.saturating_sub(used);
        if !cut.is_empty() {
            out.push(DocxRun {
                text: cut,
                bold: run.bold,
                italic: run.italic,
                underline: run.underline,
            });
        }
        if run_cut {
            was_cut = true;
            break;
        }
    }
    (out, budget - rem, was_cut)
}

fn take_chars(s: &str, max_chars: usize) -> (String, usize, bool) {
    if max_chars == 0 {
        return (String::new(), 0, !s.is_empty());
    }
    let mut count = 0usize;
    let mut byte_end = s.len();
    let mut cut = false;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            byte_end = idx;
            cut = true;
            break;
        }
        count += 1;
    }
    (s[..byte_end].to_string(), count, cut)
}

fn decode_utf8_xml(raw: &[u8]) -> Result<&str, DocumentPreviewError> {
    let s = std::str::from_utf8(raw)
        .map_err(|_| DocumentPreviewError::Parse("DOCX XML is not valid UTF-8".into()))?;
    Ok(s.strip_prefix('\u{FEFF}').unwrap_or(s))
}

fn parse_xml_strict(xml: &str) -> Result<roxmltree::Document<'_>, DocumentPreviewError> {
    roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .map_err(map_roxml_error)
}

fn parse_numbering_formats(bytes: &[u8]) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    let Ok(num_xml) = zip_guard::read_zip_entry_bounded(bytes, "word/numbering.xml") else {
        return out;
    };
    let Ok(xml_str) = decode_utf8_xml(&num_xml) else {
        return out;
    };
    let Ok(doc) = parse_xml_strict(xml_str) else {
        return out;
    };
    if validate_xml_depth(&doc).is_err() {
        return out;
    }

    let mut abstract_ordered: HashMap<String, bool> = HashMap::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() == "abstractNum"
            && let Some(abs_id) = attr_val(node, "abstractNumId")
        {
            let is_ordered = node
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "numFmt")
                .filter_map(|n| attr_val(n, "val"))
                .any(|fmt| {
                    matches!(
                        fmt,
                        "decimal"
                            | "lowerLetter"
                            | "upperLetter"
                            | "lowerRoman"
                            | "upperRoman"
                            | "ordinal"
                    )
                });
            abstract_ordered.insert(abs_id.to_string(), is_ordered);
        }
    }

    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.tag_name().name() == "num"
            && let Some(num_id) = attr_val(node, "numId")
        {
            let abs_id = node
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "abstractNumId")
                .and_then(|n| attr_val(n, "val"));
            if let Some(ordered) = abs_id.and_then(|id| abstract_ordered.get(id)).copied() {
                out.insert(num_id.to_string(), ordered);
            }
        }
    }
    out
}

fn parse_paragraph(
    p: roxmltree::Node<'_, '_>,
    numbering_formats: &HashMap<String, bool>,
    list_counters: &mut HashMap<(String, String), usize>,
) -> Option<(DocxBlock, String)> {
    let p_pr = p
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "pPr");

    let style_val = p_pr
        .and_then(|pr| {
            pr.children()
                .find(|n| n.is_element() && n.tag_name().name() == "pStyle")
        })
        .and_then(|s| attr_val(s, "val"))
        .unwrap_or("");

    let outline_lvl = p_pr
        .and_then(|pr| {
            pr.children()
                .find(|n| n.is_element() && n.tag_name().name() == "outlineLvl")
        })
        .and_then(|s| attr_val(s, "val"))
        .and_then(|v| v.parse::<u8>().ok());

    let heading_level = detect_heading_level(style_val, outline_lvl);

    let num_pr = p_pr.and_then(|pr| {
        pr.children()
            .find(|n| n.is_element() && n.tag_name().name() == "numPr")
    });

    let runs = extract_runs(p);
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    if text.trim().is_empty() {
        return None;
    }

    if let Some(level) = heading_level {
        let trimmed = text.trim().to_string();
        return Some((
            DocxBlock::Heading {
                level,
                text: trimmed.clone(),
            },
            trimmed,
        ));
    }

    if let Some(npr) = num_pr {
        let num_id = npr
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "numId")
            .and_then(|n| attr_val(n, "val"))
            .unwrap_or("0");
        let ilvl = npr
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "ilvl")
            .and_then(|n| attr_val(n, "val"))
            .unwrap_or("0");

        if num_id != "0" {
            let ordered = numbering_formats
                .get(num_id)
                .copied()
                .unwrap_or_else(|| style_val.to_ascii_lowercase().contains("number"));
            let counter = list_counters
                .entry((num_id.to_string(), ilvl.to_string()))
                .or_insert(0);
            *counter += 1;
            let index = *counter;
            let prefix = if ordered {
                format!("{index}. ")
            } else {
                "• ".to_string()
            };
            let plain = format!("{prefix}{}", text.trim());
            return Some((
                DocxBlock::ListItem {
                    ordered,
                    index,
                    runs,
                },
                plain,
            ));
        }
    }

    Some((DocxBlock::Paragraph(runs), text))
}

fn detect_heading_level(style_val: &str, outline_lvl: Option<u8>) -> Option<u8> {
    let lower = style_val.trim().to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if lower == "subtitle" {
        return Some(2);
    }
    if let Some(rest) = lower
        .strip_prefix("heading")
        .or_else(|| lower.strip_prefix("heading "))
        && let Ok(n) = rest.trim().parse::<u8>()
    {
        return Some(n.clamp(1, 6));
    }
    outline_lvl.map(|n| n.saturating_add(1).clamp(1, 6))
}

fn extract_runs(parent: roxmltree::Node<'_, '_>) -> Vec<DocxRun> {
    let mut runs: Vec<DocxRun> = Vec::new();
    for child in parent.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "r" => push_single_run(child, &mut runs),
            "hyperlink" | "ins" | "smartTag" | "sdt" => {
                for nested in child.descendants().filter(|n| n.is_element()) {
                    if nested.tag_name().name() == "r" {
                        push_single_run(nested, &mut runs);
                    }
                }
            }
            _ => {}
        }
    }
    runs
}

fn push_single_run(r: roxmltree::Node<'_, '_>, out: &mut Vec<DocxRun>) {
    let r_pr = r
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "rPr");

    let bold = r_pr.is_some_and(|pr| bool_prop(pr, "b"));
    let italic = r_pr.is_some_and(|pr| bool_prop(pr, "i"));
    let underline = r_pr.is_some_and(|pr| {
        pr.children()
            .find(|n| n.is_element() && n.tag_name().name() == "u")
            .is_some_and(|u| {
                !matches!(
                    attr_val(u, "val").unwrap_or("single"),
                    "none" | "0" | "false"
                )
            })
    });

    let mut text = String::new();
    for child in r.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "t" | "delText" => {
                if let Some(t) = child.text() {
                    text.push_str(t);
                }
            }
            "tab" => text.push('\t'),
            "br" | "cr" => text.push('\n'),
            "noBreakHyphen" => text.push('-'),
            _ => {}
        }
    }

    if text.is_empty() {
        return;
    }

    if let Some(last) = out.last_mut()
        && last.bold == bold
        && last.italic == italic
        && last.underline == underline
    {
        last.text.push_str(&text);
    } else {
        out.push(DocxRun {
            text,
            bold,
            italic,
            underline,
        });
    }
}

fn bool_prop(r_pr: roxmltree::Node<'_, '_>, tag: &str) -> bool {
    r_pr.children()
        .find(|n| n.is_element() && n.tag_name().name() == tag)
        .is_some_and(|node| {
            !matches!(
                attr_val(node, "val").unwrap_or("true"),
                "0" | "false" | "off"
            )
        })
}

fn parse_table(tbl: roxmltree::Node<'_, '_>) -> (Vec<Vec<String>>, bool) {
    let mut rows = Vec::new();
    let mut total_cells = 0usize;
    let mut truncated = false;
    for tr in tbl
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "tr")
    {
        if rows.len() >= MAX_DOCX_TABLE_ROWS || total_cells >= MAX_DOCX_TABLE_CELLS {
            truncated = true;
            break;
        }
        let mut cells = Vec::new();
        for tc in tr
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "tc")
        {
            if cells.len() >= MAX_DOCX_TABLE_COLS || total_cells >= MAX_DOCX_TABLE_CELLS {
                truncated = true;
                break;
            }
            let mut cell_parts = Vec::new();
            for p in tc
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "p")
            {
                let runs = extract_runs(p);
                let txt: String = runs.iter().map(|r| r.text.as_str()).collect();
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    cell_parts.push(trimmed.to_string());
                }
            }
            cells.push(cell_parts.join(" "));
            total_cells += 1;
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
        if truncated {
            break;
        }
    }
    (rows, truncated)
}

fn format_table_plain_text(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| row.join(" | "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn append_block_text(
    plain_text: &mut String,
    block_text: &str,
    remaining_chars: &mut usize,
) -> bool {
    if block_text.is_empty() {
        return false;
    }
    if *remaining_chars == 0 {
        return true;
    }
    let sep_chars = usize::from(!plain_text.is_empty());
    if *remaining_chars <= sep_chars {
        *remaining_chars = 0;
        return true;
    }
    if !plain_text.is_empty() {
        plain_text.push('\n');
        *remaining_chars -= 1;
    }
    let (cut, used, was_cut) = take_chars(block_text, *remaining_chars);
    plain_text.push_str(&cut);
    *remaining_chars = remaining_chars.saturating_sub(used);
    was_cut
}

fn attr_val<'a>(node: roxmltree::Node<'a, '_>, local_name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == local_name)
        .map(|a| a.value())
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn build_docx(document_xml: &str, numbering_xml: Option<&str>) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer.start_file("word/document.xml", opts).unwrap();
            writer.write_all(document_xml.as_bytes()).unwrap();
            if let Some(num) = numbering_xml {
                writer.start_file("word/numbering.xml", opts).unwrap();
                writer.write_all(num.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn count_block_chars(blocks: &[DocxBlock]) -> usize {
        blocks
            .iter()
            .map(|b| match b {
                DocxBlock::Heading { text, .. } => text.chars().count(),
                DocxBlock::Paragraph(runs) | DocxBlock::ListItem { runs, .. } => {
                    runs.iter().map(|r| r.text.chars().count()).sum()
                }
                DocxBlock::Table(rows) => rows
                    .iter()
                    .flat_map(|row| row.iter())
                    .map(|cell| cell.chars().count())
                    .sum(),
            })
            .sum()
    }

    #[test]
    fn parses_headings_runs_lists_and_tables() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>Quarterly Report</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:t>Hello </w:t></w:r>
      <w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>bold italic</w:t></w:r>
      <w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t> end</w:t></w:r>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>First item</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Col A</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Col B</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>20</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let numbering = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="10">
    <w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>
</w:numbering>"#;

        let bytes = build_docx(xml, Some(numbering));
        let parsed = parse_docx(&bytes).unwrap();
        let ParsedDocument::Docx {
            blocks,
            plain_text,
            truncated,
        } = parsed
        else {
            panic!("expected Docx");
        };
        assert!(!truncated);
        assert_eq!(
            blocks[0],
            DocxBlock::Heading {
                level: 1,
                text: "Quarterly Report".into()
            }
        );
        assert_eq!(
            blocks[1],
            DocxBlock::Paragraph(vec![
                DocxRun {
                    text: "Hello ".into(),
                    bold: false,
                    italic: false,
                    underline: false
                },
                DocxRun {
                    text: "bold italic".into(),
                    bold: true,
                    italic: true,
                    underline: false
                },
                DocxRun {
                    text: " end".into(),
                    bold: false,
                    italic: false,
                    underline: true
                },
            ])
        );
        assert_eq!(
            blocks[2],
            DocxBlock::ListItem {
                ordered: true,
                index: 1,
                runs: vec![DocxRun {
                    text: "First item".into(),
                    bold: false,
                    italic: false,
                    underline: false
                }]
            }
        );
        assert_eq!(
            blocks[3],
            DocxBlock::Table(vec![
                vec!["Col A".into(), "Col B".into()],
                vec!["10".into(), "20".into()],
            ])
        );
        assert!(plain_text.contains("Quarterly Report"));
        assert!(plain_text.contains("Col A | Col B"));
    }

    #[test]
    fn truncates_oversized_single_paragraph_without_leaving_blocks_empty() {
        let big = "A".repeat(300_000);
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>{big}</w:t></w:r></w:p></w:body>
</w:document>"#
        );
        let bytes = build_docx(&xml, None);
        let parsed = parse_docx(&bytes).unwrap();
        let ParsedDocument::Docx {
            blocks,
            plain_text,
            truncated,
        } = parsed
        else {
            panic!("expected Docx");
        };
        assert!(truncated);
        assert!(!blocks.is_empty());
        assert_eq!(plain_text.chars().count(), MAX_TEXT_PREVIEW_CHARS);
        assert_eq!(count_block_chars(&blocks), MAX_TEXT_PREVIEW_CHARS);
    }

    #[test]
    fn truncates_multi_paragraph_docx_within_char_budget() {
        let p1 = "A".repeat(200_000);
        let p2 = "B".repeat(100_000);
        let p3 = "C".repeat(50_000);
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>{p1}</w:t></w:r></w:p>
    <w:p><w:r><w:t>{p2}</w:t></w:r></w:p>
    <w:p><w:r><w:t>{p3}</w:t></w:r></w:p>
  </w:body>
</w:document>"#
        );
        let bytes = build_docx(&xml, None);
        let parsed = parse_docx(&bytes).unwrap();
        let ParsedDocument::Docx {
            blocks,
            plain_text,
            truncated,
        } = parsed
        else {
            panic!("expected Docx");
        };
        assert!(truncated);
        assert_eq!(blocks.len(), 2);
        assert!(plain_text.chars().count() <= MAX_TEXT_PREVIEW_CHARS);
        assert_eq!(count_block_chars(&blocks), MAX_TEXT_PREVIEW_CHARS);
    }

    #[test]
    fn rejects_dtd_and_excessive_xml_depth() {
        let dtd_xml = r#"<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY x "y">]><w:document xmlns:w="w"><w:body/></w:document>"#;
        let bytes = build_docx(dtd_xml, None);
        let err = parse_docx(&bytes).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::XmlLimit(_)));

        let mut deep_xml = String::from(r#"<?xml version="1.0"?><w:document xmlns:w="w"><w:body>"#);
        for _ in 0..70 {
            deep_xml.push_str("<w:n>");
        }
        deep_xml.push_str("<w:t>x</w:t>");
        for _ in 0..70 {
            deep_xml.push_str("</w:n>");
        }
        deep_xml.push_str("</w:body></w:document>");
        let deep_bytes = build_docx(&deep_xml, None);
        let err = parse_docx(&deep_bytes).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::XmlLimit(_)));
    }

    #[test]
    fn truncates_oversized_empty_cell_docx_table() {
        let mut tbl_xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:tbl>"#,
        );
        for _ in 0..150 {
            tbl_xml.push_str("<w:tr>");
            for _ in 0..40 {
                tbl_xml.push_str("<w:tc><w:p/></w:tc>");
            }
            tbl_xml.push_str("</w:tr>");
        }
        tbl_xml.push_str("</w:tbl></w:body></w:document>");
        let bytes = build_docx(&tbl_xml, None);
        let ParsedDocument::Docx {
            blocks, truncated, ..
        } = parse_docx(&bytes).unwrap()
        else {
            panic!("expected Docx");
        };
        assert!(truncated);
        let Some(DocxBlock::Table(rows)) = blocks.first() else {
            panic!("expected Table block");
        };
        assert!(rows.len() <= MAX_DOCX_TABLE_ROWS);
        assert!(rows.iter().all(|r| r.len() <= MAX_DOCX_TABLE_COLS));
        let total_cells: usize = rows.iter().map(Vec::len).sum();
        assert!(total_cells <= MAX_DOCX_TABLE_CELLS);
    }
}
