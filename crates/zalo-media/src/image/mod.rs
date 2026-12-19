//! Pure-Rust image decoding, resizing, thumbnailing, avatar cropping, and offline QR rendering.

pub mod processing;
pub mod qr;

pub use processing::{
    ZaloImageCodec, crop_avatar_jpeg_from_bytes, crop_avatar_jpeg_from_image,
    crop_avatar_jpeg_from_path, decode_image_bytes, decode_image_path, decode_jxl_bytes,
    decode_jxl_path, encode_fast_png_bytes, image_dimensions_from_bytes,
    image_dimensions_from_path, resize_thumbnail, resize_thumbnail_to_png, rgba_to_jpeg,
    rgba_to_rgb,
};
pub use qr::render_qr_png;
