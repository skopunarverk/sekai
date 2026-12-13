//! Shared zero-dependency SVG formatting and lossless stored-DEFLATE RGB PNG + Base64 encoders.
//!
//! Shared between M6 local city-plan SVG export (`city_plan_svg`) and global atlas SVG export
//! (`global_map_svg`) to keep serialization and sRGB color conversion single-sourced (DRY/SSOT).

use std::fmt::Write as _;

/// Writes a `<polyline>` element with the given stroke color and width.
pub(super) fn write_svg_polyline(out: &mut String, pts: &[(f32, f32)], stroke: &str, width: f32) {
    let _ = write!(out, "<polyline points=\"");
    write_points(out, pts);
    let _ = writeln!(out, "\" stroke=\"{stroke}\" stroke-width=\"{width:.2}\"/>");
}

/// Writes space-separated `x,y` coordinates with one decimal place.
pub(super) fn write_points(out: &mut String, pts: &[(f32, f32)]) {
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let _ = write!(out, "{x:.1},{y:.1}");
    }
}

/// Formats an sRGB `[r, g, b]` triple as `#rrggbb`.
pub(super) fn hex_rgb(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Formats an unpremultiplied sRGB `[r, g, b, a]` color as CSS `rgba(r,g,b,a)`.
pub(super) fn rgba_css(c: [u8; 4]) -> String {
    format!(
        "rgba({},{},{},{:.2})",
        c[0],
        c[1],
        c[2],
        f32::from(c[3]) / 255.0
    )
}

/// Converts a single linear light component in `[0, 1]` to 8-bit sRGB (IEC 61966-2-1).
#[inline]
pub(super) fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts linear RGBA `[r, g, b, a]` to CSS `rgba(r,g,b,a)` in sRGB space.
pub(super) fn linear_rgba_to_css(c: [f32; 4]) -> String {
    format!(
        "rgba({},{},{},{:.2})",
        linear_to_srgb_u8(c[0]),
        linear_to_srgb_u8(c[1]),
        linear_to_srgb_u8(c[2]),
        c[3].clamp(0.0, 1.0)
    )
}

/// Escapes XML special characters for safe SVG text and attribute emission.
pub(super) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Encodes an 8-bit RGB raster buffer (`width * height * 3` bytes) as a valid RFC 2083 PNG
/// using horizontal Sub filtering (PNG filter type 1) and pure-Rust zlib DEFLATE compression.
pub(super) fn encode_stored_rgb_png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    encode_filtered_png(width, height, 8, 2, 3, rgb)
}

/// Encodes an 8-bit grayscale raster buffer (`width * height` bytes) as a valid RFC 2083 PNG
/// (used for land/ocean/lake masks and engine-ready single-channel maps).
pub(super) fn encode_gray8_png(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    encode_filtered_png(width, height, 8, 0, 1, gray)
}

/// Encodes a 16-bit grayscale raster buffer (`width * height` big-endian `u16` samples) as a
/// lossless RFC 2083 16-bit grayscale PNG for terrain heightmaps in Blender / Unreal / Unity.
pub(super) fn encode_gray16_png(width: u32, height: u32, samples: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_be_bytes());
    }
    encode_filtered_png(width, height, 16, 0, 2, &bytes)
}

fn encode_filtered_png(
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    bytes_per_pixel: usize,
    pixels: &[u8],
) -> Vec<u8> {
    let row_bytes = (width as usize) * bytes_per_pixel;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(1u8); // Filter type 1: Sub (compresses smooth terrain & map gradients)
        let row = &pixels[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let left = if i >= bytes_per_pixel {
                row[i - bytes_per_pixel]
            } else {
                0
            };
            raw.push(row[i].wrapping_sub(left));
        }
    }

    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn write_png_chunk(dst: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    dst.extend_from_slice(&(data.len() as u32).to_be_bytes());
    dst.extend_from_slice(&kind);
    dst.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFF_u32;
    crc = crc32_update(crc, &kind);
    crc = crc32_update(crc, data);
    dst.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

/// Encodes arbitrary bytes as standard RFC 4648 Base64.
pub(super) fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_rgb_png_has_valid_signature_and_chunks() {
        let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128];
        let png = encode_stored_rgb_png(2, 2, &rgb);
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.ends_with(b"IEND\xAE\x42\x60\x82"));
        let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgb8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.as_raw().as_slice(), &rgb);
    }

    #[test]
    fn gray8_and_gray16_pngs_roundtrip_bit_exact() {
        let gray8 = [0u8, 128, 255, 42];
        let png8 = encode_gray8_png(2, 2, &gray8);
        let decoded8 = image::load_from_memory(&png8)
            .expect("valid gray8 PNG")
            .to_luma8();
        assert_eq!(decoded8.dimensions(), (2, 2));
        assert_eq!(decoded8.as_raw().as_slice(), &gray8);

        let gray16 = [0u16, 1234, 32768, 65535];
        let png16 = encode_gray16_png(2, 2, &gray16);
        let decoded16 = image::load_from_memory(&png16)
            .expect("valid gray16 PNG")
            .to_luma16();
        assert_eq!(decoded16.dimensions(), (2, 2));
        assert_eq!(decoded16.as_raw().as_slice(), &gray16);
    }
}
