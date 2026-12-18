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
    encode_filtered_png_with_text(width, height, 8, 2, 3, rgb, &[])
}

/// Encodes an 8-bit straight-alpha RGBA raster buffer (`width * height * 4` bytes) as a valid
/// RFC 2083 PNG (color type 6) for transparent layer stacks and transparent-ocean exports.
pub(super) fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    encode_filtered_png_with_text(width, height, 8, 6, 4, rgba, &[])
}

/// Encodes an 8-bit grayscale raster buffer (`width * height` bytes) as a valid RFC 2083 PNG
/// (used for land/ocean/lake masks and engine-ready single-channel maps).
pub(super) fn encode_gray8_png(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    encode_filtered_png_with_text(width, height, 8, 0, 1, gray, &[])
}

/// Encodes a 16-bit grayscale raster buffer (`width * height` big-endian `u16` samples) as a
/// lossless RFC 2083 16-bit grayscale PNG for terrain heightmaps in Blender / Unreal / Unity.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn encode_gray16_png(width: u32, height: u32, samples: &[u16]) -> Vec<u8> {
    encode_gray16_png_with_text(width, height, samples, &[])
}

/// Encodes a 16-bit grayscale PNG with optional uncompressed UTF-8 RFC 2083 `iTXt` metadata
/// chunks (for embedding authoritative elevation bounds and datum directly in the PNG header).
pub(super) fn encode_gray16_png_with_text(
    width: u32,
    height: u32,
    samples: &[u16],
    text_entries: &[(&str, &str)],
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_be_bytes());
    }
    encode_filtered_png_with_text(width, height, 16, 0, 2, &bytes, text_entries)
}

fn encode_filtered_png_with_text(
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    bytes_per_pixel: usize,
    pixels: &[u8],
    text_entries: &[(&str, &str)],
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

    let mut png = Vec::with_capacity(zlib.len() + 128 + text_entries.len() * 48);
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    for &(keyword, value) in text_entries {
        if keyword.is_empty() || keyword.len() > 79 {
            continue;
        }
        // RFC 2083 §11.3.4.5 iTXt: keyword \0 compression_flag(0) compression_method(0)
        // language_tag(\0) translated_keyword(\0) UTF-8 text.
        let mut payload = Vec::with_capacity(keyword.len() + 5 + value.len());
        payload.extend_from_slice(keyword.as_bytes());
        payload.extend_from_slice(&[0u8, 0u8, 0u8, 0u8, 0u8]);
        payload.extend_from_slice(value.as_bytes());
        write_png_chunk(&mut png, *b"iTXt", &payload);
    }
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

/// Packs named byte slices into a deterministic, zero-dependency PKWARE APPNOTE 6.3.3 pure-store
/// ZIP archive (method 0, UTF-8 filename flag `0x0800`; PNG entries are already zlib-compressed).
pub(super) fn encode_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let payload_total: usize = entries
        .iter()
        .map(|(n, d)| n.len() * 2 + d.len() + 96)
        .sum();
    let mut out = Vec::with_capacity(payload_total + 64);
    let mut central = Vec::with_capacity(entries.len() * 80);

    // Deterministic MS-DOS timestamp (2026-01-01 00:00:00) so identical worlds yield identical ZIPs.
    const DOS_TIME: u16 = 0;
    const DOS_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len().min(u16::MAX as usize) as u16;
        let data_len = data.len() as u32;
        let crc = !crc32_update(0xFFFF_FFFF_u32, data);
        let local_offset = out.len() as u32;

        // Local file header (30 bytes + filename + data).
        out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&0u16.to_le_bytes()); // compression method: store
        out.extend_from_slice(&DOS_TIME.to_le_bytes());
        out.extend_from_slice(&DOS_DATE.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        out.extend_from_slice(&name_bytes[..usize::from(name_len)]);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + filename).
        central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&0u16.to_le_bytes()); // method: store
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(&name_bytes[..usize::from(name_len)]);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len().min(u16::MAX as usize) as u16;
    out.extend_from_slice(&central);

    // End of central directory record (22 bytes).
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length
    out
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

    #[test]
    fn rgba_png_and_gray16_itxt_chunks_roundtrip_cleanly() {
        let rgba = [
            255u8, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 128, 128, 128, 64,
        ];
        let png = encode_rgba_png(2, 2, &rgba);
        let decoded = image::load_from_memory(&png)
            .expect("valid RGBA PNG")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.as_raw().as_slice(), &rgba);

        let gray16 = [100u16, 32768, 50000, 65535];
        let png_text = encode_gray16_png_with_text(
            2,
            2,
            &gray16,
            &[
                ("SekaiHeightmapMinMeters", "-5400.0"),
                ("SekaiHeightmapMaxMeters", "6800.0"),
            ],
        );
        assert!(png_text.windows(4).any(|w| w == b"iTXt"));
        assert!(png_text
            .windows(b"SekaiHeightmapMinMeters".len())
            .any(|w| w == b"SekaiHeightmapMinMeters"));
        let decoded16 = image::load_from_memory(&png_text)
            .expect("valid gray16 PNG with iTXt")
            .to_luma16();
        assert_eq!(decoded16.as_raw().as_slice(), &gray16);
    }

    #[test]
    fn stored_zip_packs_multiple_entries_with_valid_headers_and_eocd() {
        let zip = encode_stored_zip(&[("a.txt", b"hello"), ("sub/b.bin", &[1u8, 2, 3, 4])]);
        assert_eq!(&zip[0..4], &0x0403_4B50_u32.to_le_bytes());
        assert!(zip.windows(4).any(|w| w == 0x0201_4B50_u32.to_le_bytes()));
        let eocd_start = zip.len() - 22;
        assert_eq!(
            &zip[eocd_start..eocd_start + 4],
            &0x0605_4B50_u32.to_le_bytes()
        );
        let entry_count = u16::from_le_bytes([zip[eocd_start + 8], zip[eocd_start + 9]]);
        assert_eq!(entry_count, 2);
        assert!(zip.windows(5).any(|w| w == b"hello"));
    }
}
