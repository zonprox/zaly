//! Sandboxed pure-Rust SVG rasterizer using `roxmltree`, `usvg`, and `resvg`.

use zalo_domain::model::{DocumentPreviewError, MAX_SVG_RENDER_DIM, MAX_XML_DEPTH, MAX_XML_NODES};

const MAX_SVG_DATA_URI_BYTES: usize = 8 * 1024 * 1024;
const MAX_SVG_DATA_URI_DIM: u32 = 4_096;
const MAX_SVG_DATA_URI_PIXELS: u64 = 16_000_000;

fn is_allowed_svg_raster_data_uri(mime: &str, data: &[u8]) -> bool {
    if mime.eq_ignore_ascii_case("image/svg+xml")
        || mime.to_ascii_lowercase().contains("svg")
        || data.len() > MAX_SVG_DATA_URI_BYTES
    {
        return false;
    }
    let Some((w, h)) = crate::image::image_dimensions_from_bytes(data) else {
        return false;
    };
    w > 0
        && h > 0
        && w <= MAX_SVG_DATA_URI_DIM
        && h <= MAX_SVG_DATA_URI_DIM
        && (w as u64).saturating_mul(h as u64) <= MAX_SVG_DATA_URI_PIXELS
}

/// Validate and rasterize an SVG payload into unpremultiplied RGBA8 pixels without external I/O.
pub fn render_svg_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), DocumentPreviewError> {
    let raw_str = std::str::from_utf8(bytes)
        .map_err(|_| DocumentPreviewError::Parse("SVG payload is not valid UTF-8".into()))?;
    let svg_str = raw_str.strip_prefix('\u{FEFF}').unwrap_or(raw_str);

    let doc = roxmltree::Document::parse_with_options(
        svg_str,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_XML_NODES,
            ..Default::default()
        },
    )
    .map_err(|err| match err {
        roxmltree::Error::DtdDetected
        | roxmltree::Error::NodesLimitReached
        | roxmltree::Error::AttributesLimitReached
        | roxmltree::Error::NamespacesLimitReached
        | roxmltree::Error::EntityReferenceLoop(_) => {
            DocumentPreviewError::XmlLimit(err.to_string())
        }
        _ => DocumentPreviewError::Parse(err.to_string()),
    })?;

    validate_xml_depth(&doc)?;

    let opt = usvg::Options {
        resources_dir: None,
        ..Default::default()
    };
    let default_data = usvg::ImageHrefResolver::default_data_resolver();
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, opts, resolvers| {
                // Reject nested SVG data URIs and enforce byte + dimension bounds on raster data URIs.
                if !is_allowed_svg_raster_data_uri(mime, &data) {
                    return None;
                }
                default_data(mime, data, opts, resolvers)
            }),
            resolve_string: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };

    let tree = usvg::Tree::from_xmltree(&doc, &opt, &resolvers)
        .map_err(|e| DocumentPreviewError::Parse(e.to_string()))?;

    let size = tree.size();
    let src_w = size.width();
    let src_h = size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return Err(DocumentPreviewError::Parse(
            "SVG has invalid dimensions".into(),
        ));
    }

    let max_dim = MAX_SVG_RENDER_DIM as f32;
    let max_edge = src_w.max(src_h);
    let scale = if max_edge > max_dim {
        max_dim / max_edge
    } else {
        1.0
    };
    let out_w = (src_w * scale).round().clamp(1.0, max_dim) as u32;
    let out_h = (src_h * scale).round().clamp(1.0, max_dim) as u32;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(out_w, out_h)
        .ok_or_else(|| DocumentPreviewError::Parse("failed to allocate SVG pixmap".into()))?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    Ok((out_w, out_h, pixmap.take_demultiplied()))
}

fn validate_xml_depth(doc: &roxmltree::Document<'_>) -> Result<(), DocumentPreviewError> {
    let mut stack: Vec<(roxmltree::Node<'_, '_>, usize)> = vec![(doc.root(), 0)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_XML_DEPTH {
            return Err(DocumentPreviewError::XmlLimit(format!(
                "SVG XML depth exceeds limit of {MAX_XML_DEPTH}"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_svg_clamped_and_ignores_external_hrefs() {
        let svg = br##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="2800" height="1400" viewBox="0 0 2800 1400">
  <rect x="0" y="0" width="2800" height="1400" fill="#22aa66"/>
  <image href="https://evil.example.com/pixel.png" width="100" height="100"/>
  <image href="/etc/passwd" width="100" height="100"/>
</svg>"##;
        let (w, h, rgba) = render_svg_rgba(svg).unwrap();
        assert_eq!(w, 1400);
        assert_eq!(h, 700);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        // Verify pixel color is green from the rect (demultiplied RGBA8).
        assert_eq!(&rgba[0..4], &[0x22, 0xaa, 0x66, 0xff]);
    }

    #[test]
    fn rejects_svg_with_dtd_and_excessive_depth() {
        let dtd = br#"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        let err = render_svg_rgba(dtd).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::XmlLimit(_)));

        let mut deep =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">"#);
        for _ in 0..70 {
            deep.push_str("<g>");
        }
        for _ in 0..70 {
            deep.push_str("</g>");
        }
        deep.push_str("</svg>");
        let err = render_svg_rgba(deep.as_bytes()).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::XmlLimit(_)));
    }

    #[test]
    fn rejects_nested_svg_data_uri_and_oversized_raster_data_uri() {
        let nested_svg = b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='10' height='10' fill='#ff0000'/></svg>";
        assert!(!is_allowed_svg_raster_data_uri("image/svg+xml", nested_svg));
        assert!(!is_allowed_svg_raster_data_uri("IMAGE/SVG+XML", nested_svg));

        // Minimal PNG header claiming 20,000 x 20,000 exceeds MAX_SVG_DATA_URI_DIM.
        let mut huge_png = Vec::new();
        huge_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        huge_png.extend_from_slice(&13u32.to_be_bytes());
        huge_png.extend_from_slice(b"IHDR");
        huge_png.extend_from_slice(&20_000u32.to_be_bytes());
        huge_png.extend_from_slice(&20_000u32.to_be_bytes());
        huge_png.extend_from_slice(&[8, 6, 0, 0, 0]);
        huge_png.extend_from_slice(&[0u8; 4]);
        assert!(!is_allowed_svg_raster_data_uri("image/png", &huge_png));

        // Outer SVG constructed via from_xmltree ignores nested data:image/svg+xml and renders background rect cleanly.
        let svg = br##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
  <rect x="0" y="0" width="40" height="40" fill="#112233"/>
  <image href="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciPjxyZWN0IHdpZHRoPSI0MCIgaGVpZ2h0PSI0MCIgZmlsbD0iI2ZmMDAwMCIvPjwvc3ZnPg==" width="40" height="40"/>
</svg>"##;
        let (w, h, rgba) = render_svg_rgba(svg).unwrap();
        assert_eq!((w, h), (40, 40));
        assert_eq!(&rgba[0..4], &[0x11, 0x22, 0x33, 0xff]);
    }
}
