//! Pure safe-Rust Windows DIB (`BITMAPINFOHEADER` / `BITMAPV4HEADER` / `BITMAPV5HEADER`)
//! decoder producing tightly packed RGBA8 pixel buffers.

#![forbid(unsafe_code)]

/// Maximum accepted raw DIB payload size (80 MiB).
pub const MAX_DIB_RAW_BYTES: usize = 80 * 1024 * 1024;
/// Maximum accepted decoded pixel count (`width * height`, 16M pixels).
pub const MAX_DIB_PIXELS: usize = 16_000_000;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

const HEADER_INFO: usize = 40;
const HEADER_V2: usize = 52;
const HEADER_V3: usize = 56;
const HEADER_V4: usize = 108;
const HEADER_V5: usize = 124;

#[derive(Clone, Copy, Debug)]
struct BitMasks {
    red: u32,
    green: u32,
    blue: u32,
    alpha: u32,
}

#[inline]
fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

#[inline]
fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[inline]
fn read_i32_le(buf: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}

#[inline]
fn is_valid_channel_mask(mask: u32) -> bool {
    if mask == 0 {
        return true;
    }
    let shifted = mask >> mask.trailing_zeros();
    (shifted & shifted.wrapping_add(1)) == 0
}

#[inline]
fn extract_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let val = (pixel & mask) >> shift;
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    if max_val == 255 {
        return val as u8;
    }
    ((val as u64 * 255 + (max_val as u64 / 2)) / max_val as u64).min(255) as u8
}

/// Decode a Windows `CF_DIB` or `CF_DIBV5` memory block into `(width, height, rgba8)`.
///
/// Supports:
/// - `BITMAPINFOHEADER` (40 bytes), `BITMAPV2INFOHEADER` (52), `BITMAPV3INFOHEADER` (56),
///   `BITMAPV4HEADER` (108), and `BITMAPV5HEADER` (124)
/// - `BI_RGB` (24bpp & 32bpp with all-zero-alpha -> 255 opaque fallback, plus 16bpp 5-5-5)
/// - `BI_BITFIELDS` and `BI_ALPHABITFIELDS` (16bpp & 32bpp with arbitrary channel masks)
/// - Bottom-up (`height > 0`) and top-down (`height < 0`) row orderings
///
/// Enforces [`MAX_DIB_RAW_BYTES`] and [`MAX_DIB_PIXELS`] with checked arithmetic.
pub fn decode_dib_to_rgba(raw: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if raw.len() < HEADER_INFO || raw.len() > MAX_DIB_RAW_BYTES {
        return None;
    }

    let header_size = read_u32_le(raw, 0)? as usize;
    if !matches!(
        header_size,
        HEADER_INFO | HEADER_V2 | HEADER_V3 | HEADER_V4 | HEADER_V5
    ) || raw.len() < header_size
    {
        return None;
    }

    let width_i32 = read_i32_le(raw, 4)?;
    let height_i32 = read_i32_le(raw, 8)?;
    if width_i32 <= 0 || height_i32 == 0 {
        return None;
    }
    let width = width_i32 as u32;
    let height = height_i32.unsigned_abs();
    let top_down = height_i32 < 0;

    let planes = read_u16_le(raw, 12)?;
    if planes != 1 {
        return None;
    }
    let bpp = read_u16_le(raw, 14)?;
    if !matches!(bpp, 16 | 24 | 32) {
        return None;
    }
    let compression = read_u32_le(raw, 16)?;
    let clr_used = read_u32_le(raw, 32)?;

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if pixel_count == 0 || pixel_count > MAX_DIB_PIXELS {
        return None;
    }
    let rgba_len = pixel_count.checked_mul(4)?;

    let mut pixel_offset = header_size;
    let masks: Option<BitMasks> = match compression {
        BI_RGB => match bpp {
            24 | 32 => None,
            16 => Some(BitMasks {
                red: 0x7C00,
                green: 0x03E0,
                blue: 0x001F,
                alpha: 0,
            }),
            _ => return None,
        },
        BI_BITFIELDS | BI_ALPHABITFIELDS => {
            if !matches!(bpp, 16 | 32) {
                return None;
            }
            let (red, green, blue, alpha) = if header_size == HEADER_INFO {
                let r = read_u32_le(raw, 40)?;
                let g = read_u32_le(raw, 44)?;
                let b = read_u32_le(raw, 48)?;
                let a = if compression == BI_ALPHABITFIELDS {
                    pixel_offset = HEADER_INFO + 16;
                    read_u32_le(raw, 52)?
                } else {
                    pixel_offset = HEADER_INFO + 12;
                    0
                };
                (r, g, b, a)
            } else {
                let r = read_u32_le(raw, 40)?;
                let g = read_u32_le(raw, 44)?;
                let b = read_u32_le(raw, 48)?;
                let a = if header_size >= HEADER_V3 {
                    read_u32_le(raw, 52)?
                } else {
                    0
                };
                (r, g, b, a)
            };
            if (red | green | blue) == 0
                || !is_valid_channel_mask(red)
                || !is_valid_channel_mask(green)
                || !is_valid_channel_mask(blue)
                || !is_valid_channel_mask(alpha)
            {
                return None;
            }
            Some(BitMasks {
                red,
                green,
                blue,
                alpha,
            })
        }
        _ => return None,
    };

    if clr_used > 0 {
        let palette_bytes = usize::try_from(clr_used).ok()?.checked_mul(4)?;
        pixel_offset = pixel_offset.checked_add(palette_bytes)?;
    }

    if header_size == HEADER_V5 {
        let profile_data = read_u32_le(raw, 112)? as usize;
        let profile_size = read_u32_le(raw, 116)? as usize;
        if profile_data == pixel_offset && profile_size > 0 {
            pixel_offset = pixel_offset.checked_add(profile_size)?;
        }
    }

    let bits_per_row = (width as u64).checked_mul(bpp as u64)?;
    let row_stride_u64 = bits_per_row.checked_add(31)? / 32 * 4;
    let row_stride = usize::try_from(row_stride_u64).ok()?;
    let required_pixel_bytes = row_stride.checked_mul(height as usize)?;
    let pixel_end = pixel_offset.checked_add(required_pixel_bytes)?;
    if pixel_end > raw.len() {
        return None;
    }

    let src_pixels = &raw[pixel_offset..pixel_end];
    let w_usize = width as usize;
    let h_usize = height as usize;
    let dst_stride = w_usize.checked_mul(4)?;
    let mut rgba = vec![0u8; rgba_len];
    let mut any_nonzero_alpha = false;

    for src_y in 0..h_usize {
        let dst_y = if top_down { src_y } else { h_usize - 1 - src_y };
        let src_row = &src_pixels[src_y * row_stride..(src_y + 1) * row_stride];
        let dst_row = &mut rgba[dst_y * dst_stride..(dst_y + 1) * dst_stride];

        match (bpp, masks) {
            (24, None) => {
                for x in 0..w_usize {
                    let s = x * 3;
                    let d = x * 4;
                    dst_row[d] = src_row[s + 2];
                    dst_row[d + 1] = src_row[s + 1];
                    dst_row[d + 2] = src_row[s];
                    dst_row[d + 3] = 255;
                }
            }
            (32, None) => {
                for x in 0..w_usize {
                    let s = x * 4;
                    let a = src_row[s + 3];
                    if a != 0 {
                        any_nonzero_alpha = true;
                    }
                    dst_row[s] = src_row[s + 2];
                    dst_row[s + 1] = src_row[s + 1];
                    dst_row[s + 2] = src_row[s];
                    dst_row[s + 3] = a;
                }
            }
            (16, Some(m)) => {
                for x in 0..w_usize {
                    let s = x * 2;
                    let d = x * 4;
                    let px = u16::from_le_bytes([src_row[s], src_row[s + 1]]) as u32;
                    dst_row[d] = extract_channel(px, m.red);
                    dst_row[d + 1] = extract_channel(px, m.green);
                    dst_row[d + 2] = extract_channel(px, m.blue);
                    dst_row[d + 3] = if m.alpha != 0 {
                        extract_channel(px, m.alpha)
                    } else {
                        255
                    };
                }
            }
            (32, Some(m)) => {
                for x in 0..w_usize {
                    let s = x * 4;
                    let px = u32::from_le_bytes([
                        src_row[s],
                        src_row[s + 1],
                        src_row[s + 2],
                        src_row[s + 3],
                    ]);
                    dst_row[s] = extract_channel(px, m.red);
                    dst_row[s + 1] = extract_channel(px, m.green);
                    dst_row[s + 2] = extract_channel(px, m.blue);
                    dst_row[s + 3] = if m.alpha != 0 {
                        extract_channel(px, m.alpha)
                    } else {
                        255
                    };
                }
            }
            _ => return None,
        }
    }

    if bpp == 32 && masks.is_none() && !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    Some((width, height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_header(
        buf: &mut Vec<u8>,
        header_size: u32,
        width: i32,
        height: i32,
        bpp: u16,
        compression: u32,
    ) {
        buf.extend_from_slice(&header_size.to_le_bytes());
        buf.extend_from_slice(&width.to_le_bytes());
        buf.extend_from_slice(&height.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // planes
        buf.extend_from_slice(&bpp.to_le_bytes());
        buf.extend_from_slice(&compression.to_le_bytes());
        buf.extend_from_slice(&[0u8; 20]); // sizeImage..clrImportant
        if header_size > HEADER_INFO as u32 {
            buf.resize(header_size as usize, 0);
        }
    }

    #[test]
    fn decodes_24bpp_bi_rgb_bottom_up_with_padding() {
        let mut dib = Vec::new();
        push_header(&mut dib, 40, 2, 2, 24, BI_RGB);
        // Bottom row (y = 1 in top-down): 2px * 3B = 6B + 2B padding = 8B
        // Pixel (0,1) = blue (B=255,G=0,R=0), Pixel (1,1) = green (B=0,G=255,R=0)
        dib.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]);
        // Top row (y = 0): Pixel (0,0) = red (B=0,G=0,R=255), Pixel (1,0) = white
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]);

        let (w, h, rgba) = decode_dib_to_rgba(&dib).expect("24bpp dib");
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, // (0,0) red
                255, 255, 255, 255, // (1,0) white
                0, 0, 255, 255, // (0,1) blue
                0, 255, 0, 255, // (1,1) green
            ]
        );
    }

    #[test]
    fn decodes_32bpp_bi_rgb_all_zero_alpha_falls_back_to_opaque() {
        let mut dib = Vec::new();
        push_header(&mut dib, 40, 2, 1, 32, BI_RGB);
        // BGRA with alpha = 0 for all pixels
        dib.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);

        let (w, h, rgba) = decode_dib_to_rgba(&dib).expect("32bpp all-zero alpha");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn decodes_32bpp_bi_rgb_preserves_nonzero_alpha() {
        let mut dib = Vec::new();
        push_header(&mut dib, 40, 2, 1, 32, BI_RGB);
        dib.extend_from_slice(&[10, 20, 30, 128, 40, 50, 60, 0]);

        let (_, _, rgba) = decode_dib_to_rgba(&dib).expect("32bpp nonzero alpha");
        assert_eq!(rgba, vec![30, 20, 10, 128, 60, 50, 40, 0]);
    }

    #[test]
    fn decodes_32bpp_bi_bitfields_bgra_and_rgba_masks() {
        // BITMAPINFOHEADER + BI_BITFIELDS (3 masks: BGRA layout in little-endian u32)
        let mut dib = Vec::new();
        push_header(&mut dib, 40, 1, 2, 32, BI_BITFIELDS);
        dib.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dib.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dib.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        // Bottom row (y=1): R=1, G=2, B=3
        dib.extend_from_slice(&0x0001_0203u32.to_le_bytes());
        // Top row (y=0): R=250, G=120, B=15
        dib.extend_from_slice(&0x00FA_780Fu32.to_le_bytes());

        let (w, h, rgba) = decode_dib_to_rgba(&dib).expect("32bpp BI_BITFIELDS BGRA");
        assert_eq!((w, h), (1, 2));
        assert_eq!(rgba, vec![250, 120, 15, 255, 1, 2, 3, 255]);

        // BITMAPV5HEADER + BI_BITFIELDS with RGBA masks (R=0x000000FF, G=0x0000FF00, B=0x00FF0000, A=0xFF000000)
        let mut v5 = Vec::new();
        push_header(&mut v5, 124, 1, -1, 32, BI_BITFIELDS);
        v5[40..44].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        v5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        v5[48..52].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        v5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        // Pixel: R=0x11, G=0x22, B=0x33, A=0xCC -> 0xCC332211
        v5.extend_from_slice(&0xCC33_2211u32.to_le_bytes());

        let (w5, h5, rgba5) = decode_dib_to_rgba(&v5).expect("v5 RGBA masks");
        assert_eq!((w5, h5), (1, 1));
        assert_eq!(rgba5, vec![0x11, 0x22, 0x33, 0xCC]);
    }

    #[test]
    fn decodes_16bpp_bi_bitfields_rgb565_and_top_down_negative_height() {
        let mut dib = Vec::new();
        push_header(&mut dib, 40, 2, -2, 16, BI_BITFIELDS);
        dib.extend_from_slice(&0xF800u32.to_le_bytes()); // R (5 bits)
        dib.extend_from_slice(&0x07E0u32.to_le_bytes()); // G (6 bits)
        dib.extend_from_slice(&0x001Fu32.to_le_bytes()); // B (5 bits)
        // Top row (y=0): pure red (0xF800), pure green (0x07E0) -> 4 bytes (no padding)
        dib.extend_from_slice(&0xF800u16.to_le_bytes());
        dib.extend_from_slice(&0x07E0u16.to_le_bytes());
        // Bottom row (y=1): pure blue (0x001F), black (0x0000)
        dib.extend_from_slice(&0x001Fu16.to_le_bytes());
        dib.extend_from_slice(&0x0000u16.to_le_bytes());

        let (w, h, rgba) = decode_dib_to_rgba(&dib).expect("16bpp RGB565 top-down");
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, // (0,0)
                0, 255, 0, 255, // (1,0)
                0, 0, 255, 255, // (0,1)
                0, 0, 0, 255, // (1,1)
            ]
        );
    }

    #[test]
    fn rejects_oversized_overflow_and_truncated_inputs() {
        // Too short header
        assert!(decode_dib_to_rgba(&[0u8; 39]).is_none());

        // Oversized pixel count (> 16_000_000)
        let mut huge = Vec::new();
        push_header(&mut huge, 40, 5000, 4000, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&huge).is_none());

        // Overflowing dimensions (i32::MAX * 2)
        let mut overflow = Vec::new();
        push_header(&mut overflow, 40, i32::MAX, 2, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&overflow).is_none());

        // Negative width or zero height or i32::MIN height
        let mut neg_w = Vec::new();
        push_header(&mut neg_w, 40, -1, 1, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&neg_w).is_none());

        let mut zero_h = Vec::new();
        push_header(&mut zero_h, 40, 1, 0, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&zero_h).is_none());

        let mut min_h = Vec::new();
        push_header(&mut min_h, 40, 1, i32::MIN, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&min_h).is_none());

        // Truncated pixel payload
        let mut truncated = Vec::new();
        push_header(&mut truncated, 40, 2, 2, 32, BI_RGB);
        truncated.extend_from_slice(&[0u8; 12]); // expects 16 bytes
        assert!(decode_dib_to_rgba(&truncated).is_none());

        // Invalid header size
        let mut bad_hdr = vec![0u8; 64];
        bad_hdr[0..4].copy_from_slice(&44u32.to_le_bytes());
        assert!(decode_dib_to_rgba(&bad_hdr).is_none());
    }
}
