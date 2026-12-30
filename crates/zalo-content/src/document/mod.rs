//! Pure Layer-1 document validation and text/structure extraction modules.

pub mod docx;
pub mod pdf_text;
pub mod spreadsheet;
pub mod text;
pub mod zip_guard;

pub use zip_guard::{ZipExtractLimits, zip_extract_reader_safe, zip_extract_safe};

use zalo_domain::model::{DocumentPreviewError, MAX_XML_DEPTH};

pub(crate) fn map_roxml_error(err: roxmltree::Error) -> DocumentPreviewError {
    match err {
        roxmltree::Error::DtdDetected
        | roxmltree::Error::NodesLimitReached
        | roxmltree::Error::AttributesLimitReached
        | roxmltree::Error::NamespacesLimitReached
        | roxmltree::Error::EntityReferenceLoop(_) => {
            DocumentPreviewError::XmlLimit(err.to_string())
        }
        _ => DocumentPreviewError::Parse(err.to_string()),
    }
}

/// Iteratively verify that an XML tree never exceeds `MAX_XML_DEPTH`.
pub(crate) fn validate_xml_depth(
    doc: &roxmltree::Document<'_>,
) -> Result<(), DocumentPreviewError> {
    let mut stack: Vec<(roxmltree::Node<'_, '_>, usize)> = vec![(doc.root(), 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_XML_DEPTH {
            return Err(DocumentPreviewError::XmlLimit(format!(
                "XML nesting depth exceeds limit of {MAX_XML_DEPTH}"
            )));
        }
        for child in node.children() {
            if child.is_element() {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(())
}
