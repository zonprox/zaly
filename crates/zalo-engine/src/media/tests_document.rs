//! Unit and fixture tests for bounded document preview loading and parsing in `MediaService`.

use std::time::Duration;

use zalo_domain::model::{
    DocumentKind, DocumentPreviewError, DocumentSource, MAX_OOXML_ENTRIES, MAX_PDF_PREVIEW_PAGES,
    MAX_PREVIEW_BYTES, ParsedDocument,
};

use super::MediaService;
use super::document_preview::{is_allowed_preview_url, run_parse_with_timeout};
use super::tests::test_ctx;

fn make_source(
    title: &str,
    url: &str,
    local_path: Option<String>,
    declared_size: Option<u64>,
    kind: DocumentKind,
) -> DocumentSource {
    DocumentSource {
        cache_key: format!("test:{title}"),
        title: title.to_string(),
        url: url.to_string(),
        local_path,
        declared_size,
        kind,
    }
}

#[tokio::test]
async fn rejects_declared_size_exceeding_10_mib() {
    let (ctx, dir) = test_ctx("doc-declared-large");
    let svc = MediaService::new(&ctx);
    let src = make_source(
        "huge.pdf",
        "https://f20.zdn.vn/huge.pdf",
        None,
        Some((MAX_PREVIEW_BYTES as u64) + 1),
        DocumentKind::Pdf,
    );
    let err = svc.load_document_preview(src).await.unwrap_err();
    assert!(matches!(
        err,
        DocumentPreviewError::TooLarge {
            size,
            limit: MAX_PREVIEW_BYTES
        } if size == (MAX_PREVIEW_BYTES as u64) + 1
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn rejects_local_file_exceeding_10_mib() {
    let (ctx, dir) = test_ctx("doc-local-large");
    std::fs::create_dir_all(&dir).unwrap();
    let file_path = dir.join("big.txt");
    std::fs::write(&file_path, vec![b'x'; MAX_PREVIEW_BYTES + 1]).unwrap();

    let svc = MediaService::new(&ctx);
    let src = make_source(
        "big.txt",
        "",
        Some(file_path.to_string_lossy().into_owned()),
        None,
        DocumentKind::Text,
    );
    let err = svc.load_document_preview(src).await.unwrap_err();
    assert!(matches!(err, DocumentPreviewError::TooLarge { .. }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn loads_local_json_csv_and_svg_without_disk_litter() {
    let (ctx, dir) = test_ctx("doc-local-ok");
    std::fs::create_dir_all(&dir).unwrap();
    let svc = MediaService::new(&ctx);

    let json_path = dir.join("config.json");
    std::fs::write(&json_path, br#"{"service":"zaly","ok":true}"#).unwrap();
    let parsed_json = svc
        .load_document_preview(make_source(
            "config.json",
            "",
            Some(json_path.to_string_lossy().into_owned()),
            None,
            DocumentKind::Text,
        ))
        .await
        .unwrap();
    match parsed_json {
        ParsedDocument::Text {
            language, content, ..
        } => {
            assert_eq!(language, "json");
            assert!(content.contains("\"service\": \"zaly\""));
        }
        other => panic!("expected Text, got {other:?}"),
    }

    let csv_path = dir.join("data.csv");
    std::fs::write(&csv_path, b"a,b\n1,2\n").unwrap();
    let parsed_csv = svc
        .load_document_preview(make_source(
            "data.csv",
            "",
            Some(csv_path.to_string_lossy().into_owned()),
            None,
            DocumentKind::Spreadsheet,
        ))
        .await
        .unwrap();
    match parsed_csv {
        ParsedDocument::Spreadsheet { sheets, .. } => {
            assert_eq!(sheets.len(), 1);
            assert_eq!(sheets[0].rows[1], vec!["1", "2"]);
        }
        other => panic!("expected Spreadsheet, got {other:?}"),
    }

    let svg_path = dir.join("icon.svg");
    std::fs::write(
        &svg_path,
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#112233"/></svg>"##,
    )
    .unwrap();
    let parsed_svg = svc
        .load_document_preview(make_source(
            "icon.svg",
            "",
            Some(svg_path.to_string_lossy().into_owned()),
            None,
            DocumentKind::Svg,
        ))
        .await
        .unwrap();
    match parsed_svg {
        ParsedDocument::Svg {
            width,
            height,
            rgba,
            source_text,
            ..
        } => {
            assert_eq!((width, height), (32, 32));
            assert_eq!(rgba.len(), 32 * 32 * 4);
            assert!(source_text.contains("<svg"));
        }
        other => panic!("expected Svg, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stale_local_path_falls_back_to_url_validation() {
    let (ctx, dir) = test_ctx("doc-stale-fallback");
    let svc = MediaService::new(&ctx);
    let missing = dir.join("does-not-exist.pdf");
    let src = make_source(
        "does-not-exist.pdf",
        "http://evil.example.com/file.pdf",
        Some(missing.to_string_lossy().into_owned()),
        None,
        DocumentKind::Pdf,
    );
    // Should fall back from missing local_path to URL download and reject non-HTTPS / untrusted host.
    let err = svc.load_document_preview(src).await.unwrap_err();
    assert!(matches!(err, DocumentPreviewError::Network(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_url_allowlist_requires_https_and_zalo_host() {
    assert!(is_allowed_preview_url(
        &url::Url::parse("https://f20.zdn.vn/doc.pdf").unwrap()
    ));
    assert!(!is_allowed_preview_url(
        &url::Url::parse("http://f20.zdn.vn/doc.pdf").unwrap()
    ));
    assert!(!is_allowed_preview_url(
        &url::Url::parse("https://evil.example.com/doc.pdf").unwrap()
    ));
}

#[tokio::test]
async fn blocking_parse_timeout_returns_timeout_error() {
    let err = run_parse_with_timeout(Duration::from_millis(20), || {
        std::thread::sleep(Duration::from_millis(120));
        Ok(ParsedDocument::Text {
            language: "text".into(),
            content: String::new(),
            line_count: 0,
            truncated: false,
        })
    })
    .await
    .unwrap_err();
    assert_eq!(err, DocumentPreviewError::Timeout);
}

fn build_test_pdf(page_count: usize) -> Vec<u8> {
    let mut objs: Vec<String> = Vec::new();
    let page_refs: Vec<String> = (0..page_count)
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    objs.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        page_refs.join(" "),
        page_count
    ));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());

    for i in 0..page_count {
        let page_id = 4 + 2 * i;
        let content_id = page_id + 1;
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        let stream_body = format!("BT /F1 14 Tf 40 700 Td (Page {}) Tj ET", i + 1);
        objs.push(format!(
            "<< /Length {} >>\nstream\n{stream_body}\nendstream",
            stream_body.len()
        ));
    }

    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objs.len() + 1);
    offsets.push(0usize);
    for (idx, body) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", idx + 1));
    }
    let xref_offset = pdf.len();
    pdf.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objs.len() + 1
    ));
    for off in offsets.iter().skip(1) {
        pdf.push_str(&format!("{off:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objs.len() + 1
    ));
    pdf.into_bytes()
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let len = data.len() as u32;
        let nlen = name_bytes.len() as u16;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[tokio::test]
async fn loads_local_pdf_docx_and_rejects_spoofed_xls_and_svg_dtd() {
    let (ctx, dir) = test_ctx("doc-local-formats");
    std::fs::create_dir_all(&dir).unwrap();
    let svc = MediaService::new(&ctx);

    // 1. 10-page PDF caps visual render at 8 pages while extracting text across pages.
    let pdf_path = dir.join("deck.pdf");
    std::fs::write(&pdf_path, build_test_pdf(10)).unwrap();
    let parsed_pdf = svc
        .load_document_preview(make_source(
            "deck.pdf",
            "",
            Some(pdf_path.to_string_lossy().into_owned()),
            None,
            DocumentKind::Pdf,
        ))
        .await
        .unwrap();
    match parsed_pdf {
        ParsedDocument::Pdf {
            total_pages,
            pages,
            page_texts,
            truncated_pages,
        } => {
            assert_eq!(total_pages, 10);
            assert_eq!(pages.len(), MAX_PDF_PREVIEW_PAGES);
            assert!(truncated_pages);
            assert_eq!(page_texts.len(), 10);
            assert!(page_texts[0].contains("Page 1"));
            assert!(page_texts[9].contains("Page 10"));
        }
        other => panic!("expected Pdf, got {other:?}"),
    }

    // 2. Valid DOCX loads through MediaService.
    let docx_xml = br#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello DOCX</w:t></w:r></w:p></w:body></w:document>"#;
    let docx_path = dir.join("memo.docx");
    std::fs::write(
        &docx_path,
        build_stored_zip(&[("word/document.xml", docx_xml)]),
    )
    .unwrap();
    let parsed_docx = svc
        .load_document_preview(make_source(
            "memo.docx",
            "",
            Some(docx_path.to_string_lossy().into_owned()),
            None,
            DocumentKind::Docx,
        ))
        .await
        .unwrap();
    match parsed_docx {
        ParsedDocument::Docx { plain_text, .. } => {
            assert!(plain_text.contains("Hello DOCX"));
        }
        other => panic!("expected Docx, got {other:?}"),
    }

    // 3. Extension-spoofed `.xls` containing > MAX_OOXML_ENTRIES ZIP bomb is rejected.
    let names: Vec<String> = (0..=MAX_OOXML_ENTRIES)
        .map(|i| format!("e{i}.xml"))
        .collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), b"".as_slice())).collect();
    let spoofed_xls = dir.join("spoofed.xls");
    std::fs::write(&spoofed_xls, build_stored_zip(&entries)).unwrap();
    let err_xls = svc
        .load_document_preview(make_source(
            "spoofed.xls",
            "",
            Some(spoofed_xls.to_string_lossy().into_owned()),
            None,
            DocumentKind::Spreadsheet,
        ))
        .await
        .unwrap_err();
    assert!(matches!(err_xls, DocumentPreviewError::ZipBomb(_)));

    // 4. SVG with XML DTD is rejected with XmlLimit.
    let svg_dtd = dir.join("bad.svg");
    std::fs::write(
        &svg_dtd,
        br#"<!DOCTYPE svg [<!ENTITY a "b">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#,
    )
    .unwrap();
    let err_svg = svc
        .load_document_preview(make_source(
            "bad.svg",
            "",
            Some(svg_dtd.to_string_lossy().into_owned()),
            None,
            DocumentKind::Svg,
        ))
        .await
        .unwrap_err();
    assert!(matches!(err_svg, DocumentPreviewError::XmlLimit(_)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_http_404_and_410_map_to_expired_error() {
    use super::document_preview::map_preview_http_status;
    assert_eq!(
        map_preview_http_status(reqwest::StatusCode::NOT_FOUND),
        DocumentPreviewError::Expired
    );
    assert_eq!(
        map_preview_http_status(reqwest::StatusCode::GONE),
        DocumentPreviewError::Expired
    );
    assert!(matches!(
        map_preview_http_status(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
        DocumentPreviewError::Network(_)
    ));
}

#[test]
fn effective_file_name_falls_back_on_numeric_suffix_and_preserves_valid_extensions() {
    use super::document_preview::effective_file_name;

    assert_eq!(
        effective_file_name("Sales.2026.01", "https://cdn.zdn.vn/files/sales.csv"),
        "sales.csv"
    );
    assert_eq!(
        effective_file_name("Monthly Report", "https://cdn.zdn.vn/files/report.pdf?dl=1"),
        "report.pdf"
    );
    assert_eq!(
        effective_file_name(
            "[Invoice] report.v2.final.pdf",
            "https://cdn.zdn.vn/file.bin"
        ),
        "[Invoice] report.v2.final.pdf"
    );
    assert_eq!(
        effective_file_name("Dockerfile", "https://cdn.zdn.vn/blob"),
        "Dockerfile"
    );
}
