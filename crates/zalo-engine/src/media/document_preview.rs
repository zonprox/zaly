//! In-RAM, security-bounded document preview loader and parser orchestration.

use std::path::Path;
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use zalo_domain::model::{
    DocumentKind, DocumentPreviewError, DocumentSource, MAX_PDF_PREVIEW_PAGES, MAX_PDF_TEXT_PAGES,
    MAX_PREVIEW_BYTES, ParsedDocument,
};

use super::{download, photo_host_allowed};
use crate::context::EngineContext;

const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(30);
const PARSE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONCURRENT_DOC_PARSES: usize = 4;
static DOC_PARSE_SEM: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(MAX_CONCURRENT_DOC_PARSES);
const ZALO_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ZaloPC/26.0 Chrome/126.0.0.0 Safari/537.36";

/// Load, validate, and parse/rasterize a document preview strictly in RAM (zero disk litter).
pub(crate) async fn load_document_preview(
    ctx: &EngineContext,
    source: DocumentSource,
) -> Result<ParsedDocument, DocumentPreviewError> {
    if let Some(size) = source.declared_size
        && size > MAX_PREVIEW_BYTES as u64
    {
        return Err(DocumentPreviewError::TooLarge {
            size,
            limit: MAX_PREVIEW_BYTES,
        });
    }

    let bytes = load_document_bytes(ctx, &source).await?;
    let file_name = effective_file_name(&source.title, &source.url);
    let kind = source.kind;

    run_parse_with_timeout(PARSE_TIMEOUT, move || {
        parse_document_bytes(&bytes, &file_name, kind)
    })
    .await
}

pub(crate) async fn run_parse_with_timeout<F>(
    timeout_dur: Duration,
    task: F,
) -> Result<ParsedDocument, DocumentPreviewError>
where
    F: FnOnce() -> Result<ParsedDocument, DocumentPreviewError> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + timeout_dur;
    let permit = tokio::time::timeout_at(deadline, DOC_PARSE_SEM.acquire())
        .await
        .map_err(|_| DocumentPreviewError::Timeout)?
        .map_err(|_| DocumentPreviewError::Parse("document parse semaphore closed".into()))?;
    let handle = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        task()
    });
    match tokio::time::timeout_at(deadline, handle).await {
        Ok(Ok(res)) => res,
        Ok(Err(join_err)) => Err(DocumentPreviewError::Parse(format!(
            "document worker failed: {join_err}"
        ))),
        Err(_) => Err(DocumentPreviewError::Timeout),
    }
}

pub(crate) fn parse_document_bytes(
    bytes: &[u8],
    file_name: &str,
    kind: DocumentKind,
) -> Result<ParsedDocument, DocumentPreviewError> {
    match kind {
        DocumentKind::Pdf => {
            let (total_pages, pages) =
                zalo_media::document::pdf::render_pdf_pages(bytes, MAX_PDF_PREVIEW_PAGES, 1.5)?;
            let (_, page_texts) =
                zalo_content::document::pdf_text::extract_pdf_text(bytes, MAX_PDF_TEXT_PAGES)?;
            Ok(ParsedDocument::Pdf {
                total_pages,
                pages,
                page_texts,
                truncated_pages: total_pages > MAX_PDF_PREVIEW_PAGES,
            })
        }
        DocumentKind::Docx => zalo_content::document::docx::parse_docx(bytes),
        DocumentKind::Spreadsheet => {
            zalo_content::document::spreadsheet::parse_spreadsheet(bytes, file_name)
        }
        DocumentKind::Text => zalo_content::document::text::parse_text(bytes, file_name),
        DocumentKind::Svg => {
            let (width, height, rgba) = zalo_media::document::svg::render_svg_rgba(bytes)?;
            let (source_text, truncated_source) =
                match zalo_content::document::text::parse_text(bytes, file_name)? {
                    ParsedDocument::Text {
                        content, truncated, ..
                    } => (content, truncated),
                    _ => (String::new(), false),
                };
            Ok(ParsedDocument::Svg {
                width,
                height,
                rgba,
                source_text,
                truncated_source,
            })
        }
    }
}

async fn load_document_bytes(
    ctx: &EngineContext,
    source: &DocumentSource,
) -> Result<Vec<u8>, DocumentPreviewError> {
    if let Some(local) = source
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(bytes) = try_read_local_bounded(Path::new(local)).await?
    {
        return Ok(bytes);
    }

    let trimmed_url = source.url.trim();
    if !trimmed_url.is_empty() {
        if let Some(saved) = download::saved_file(ctx, &source.title, trimmed_url)
            && let Some(bytes) = try_read_local_bounded(Path::new(&saved)).await?
        {
            return Ok(bytes);
        }
        return download_preview_in_ram(ctx, trimmed_url).await;
    }

    Err(DocumentPreviewError::Parse(
        "document source has neither a readable local file nor a download URL".into(),
    ))
}

async fn try_read_local_bounded(path: &Path) -> Result<Option<Vec<u8>>, DocumentPreviewError> {
    let md = match tokio::fs::metadata(path).await {
        Ok(md) => md,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(DocumentPreviewError::Parse(format!(
                "failed reading local document metadata: {err}"
            )));
        }
    };
    if !md.is_file() {
        return Ok(None);
    }
    if md.len() > MAX_PREVIEW_BYTES as u64 {
        return Err(DocumentPreviewError::TooLarge {
            size: md.len(),
            limit: MAX_PREVIEW_BYTES,
        });
    }

    let file = tokio::fs::File::open(path).await.map_err(|err| {
        DocumentPreviewError::Parse(format!("failed opening local document: {err}"))
    })?;
    let mut out = Vec::with_capacity(md.len().min(MAX_PREVIEW_BYTES as u64) as usize);
    let mut limited = file.take((MAX_PREVIEW_BYTES + 1) as u64);
    limited.read_to_end(&mut out).await.map_err(|err| {
        DocumentPreviewError::Parse(format!("failed reading local document: {err}"))
    })?;

    if out.len() > MAX_PREVIEW_BYTES {
        return Err(DocumentPreviewError::TooLarge {
            size: out.len() as u64,
            limit: MAX_PREVIEW_BYTES,
        });
    }
    Ok(Some(out))
}

pub(crate) fn is_allowed_preview_url(url: &url::Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(photo_host_allowed)
}

pub(crate) fn map_preview_http_status(status: reqwest::StatusCode) -> DocumentPreviewError {
    if matches!(
        status,
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    ) {
        DocumentPreviewError::Expired
    } else {
        DocumentPreviewError::Network(format!("HTTP {status}"))
    }
}

async fn download_preview_in_ram(
    ctx: &EngineContext,
    raw_url: &str,
) -> Result<Vec<u8>, DocumentPreviewError> {
    let parsed = url::Url::parse(raw_url)
        .map_err(|e| DocumentPreviewError::Network(format!("invalid download URL: {e}")))?;
    if !is_allowed_preview_url(&parsed) {
        return Err(DocumentPreviewError::Network(
            "only HTTPS downloads from trusted Zalo media hosts are allowed".into(),
        ));
    }

    let send_cookies = super::is_zalo_cookie_host(parsed.host_str().unwrap_or(""));
    let cookie_hdr = if send_cookies {
        ctx.session_parts()
            .ok()
            .map(|p| p.cookies.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let client = ctx
        .http_pool
        .media_download()
        .map_err(DocumentPreviewError::Network)?;
    let mut req = client
        .get(parsed)
        .header("Referer", "https://chat.zalo.me/")
        .header("User-Agent", ZALO_USER_AGENT);
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| DocumentPreviewError::Network(e.to_string()))?;

    if !is_allowed_preview_url(resp.url()) {
        return Err(DocumentPreviewError::Network(
            "final URL violated HTTPS / host allowlist".into(),
        ));
    }
    if !resp.status().is_success() {
        return Err(map_preview_http_status(resp.status()));
    }

    if let Some(len) = resp.content_length()
        && len > MAX_PREVIEW_BYTES as u64
    {
        return Err(DocumentPreviewError::TooLarge {
            size: len,
            limit: MAX_PREVIEW_BYTES,
        });
    }

    let initial_cap = resp
        .content_length()
        .and_then(|l| usize::try_from(l).ok())
        .map(|l| l.min(MAX_PREVIEW_BYTES))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);

    let stream_res = tokio::time::timeout(STREAM_READ_TIMEOUT, async {
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| DocumentPreviewError::Network(e.to_string()))?
        {
            let next_len = buf.len().saturating_add(chunk.len());
            if next_len > MAX_PREVIEW_BYTES {
                return Err(DocumentPreviewError::TooLarge {
                    size: next_len as u64,
                    limit: MAX_PREVIEW_BYTES,
                });
            }
            buf.extend_from_slice(&chunk);
        }
        Ok::<(), DocumentPreviewError>(())
    })
    .await;

    match stream_res {
        Ok(Ok(())) => Ok(buf),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(DocumentPreviewError::Timeout),
    }
}

pub(crate) fn effective_file_name(title: &str, url: &str) -> String {
    let t = title.trim();
    if !t.is_empty() {
        let last = t.rsplit(['/', '\\']).next().unwrap_or(t).trim();
        if DocumentKind::detect(last, "").is_some() {
            return last.to_string();
        }
        if let Some((stem, ext)) = last.rsplit_once('.')
            && !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 10
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && !ext.chars().all(|c| c.is_ascii_digit())
        {
            return last.to_string();
        }
    }
    let clean_url = url.split('#').next().unwrap_or(url);
    let clean_url = clean_url.split('?').next().unwrap_or(clean_url);
    let seg = clean_url.rsplit('/').next().unwrap_or("").trim();
    if !seg.is_empty() {
        seg.to_string()
    } else {
        t.to_string()
    }
}
