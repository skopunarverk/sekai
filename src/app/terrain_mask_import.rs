//! PNG/JPEG contour-mask and grayscale-heightmap importer for Sekai Atlas recipes.
//!
//! Decodes user-supplied PNG (8/16-bit grayscale, RGB, RGBA, indexed) or JPEG images into
//! normalized 8-bit luminance, area-box downsamples oversized rasters to the authoritative
//! `<= 512 × 256` recipe grid, auto-detects contour vs heightmap mode, and packs the result
//! into a portable [`ImportedTerrainMask`] (`2026-12-14-world-authoring-sculpt-design.md`).

use std::path::Path;

use image::{DynamicImage, GenericImageView};
use thiserror::Error;

use crate::world::natural::{
    ImportedMaskMode, ImportedTerrainMask, IMPORTED_MASK_HEIGHT_RANGE, IMPORTED_MASK_WIDTH_RANGE,
};

/// Maximum source image file size read from disk before decoding (32 MiB resource guard).
pub(crate) const MAX_SOURCE_IMAGE_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum pixel dimension accepted along either axis of a source image before resampling.
const MAX_SOURCE_IMAGE_EDGE_PX: u32 = 16_384;

/// Failures returned while loading or converting an external terrain image.
#[derive(Debug, Error)]
pub(crate) enum TerrainMaskImportError {
    /// Reading the image file from disk failed.
    #[error("无法读取图像文件：{0}")]
    Io(#[from] std::io::Error),
    /// The file exceeds the safe pre-decode size budget.
    #[error("图像文件过大（上限 32 MiB）")]
    FileTooLarge,
    /// The file is not a valid PNG or JPEG image.
    #[error("无法解码 PNG/JPEG 图像：{0}")]
    Decode(#[from] image::ImageError),
    /// Image dimensions are zero or exceed the safe pixel limit.
    #[error("图像尺寸不支持（{0}×{1}）")]
    InvalidDimensions(u32, u32),
    /// The converted mask failed terrain recipe validation.
    #[error("轮廓图参数校验失败：{0}")]
    Mask(#[from] civ_atlas_terrain::TerrainError),
}

/// Decoded and compressed terrain mask alongside human-readable import diagnostics.
#[derive(Debug, Clone)]
pub(crate) struct ImportedMaskLoadResult {
    /// Validated portable mask ready to commit into `AuthorInputs::terrain_edits.imported_mask`.
    pub mask: ImportedTerrainMask,
    /// Original `[width, height]` of the user's source image in pixels.
    pub source_size: [u32; 2],
    /// Size of the Base64-encoded compressed raster stored inside the `.sekai` recipe.
    pub encoded_bytes: usize,
}

/// Reads and converts a PNG or JPEG file from disk into a portable [`ImportedTerrainMask`].
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn import_terrain_mask_from_path(
    path: &Path,
) -> Result<ImportedMaskLoadResult, TerrainMaskImportError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_SOURCE_IMAGE_FILE_BYTES {
        return Err(TerrainMaskImportError::FileTooLarge);
    }
    let bytes = std::fs::read(path)?;
    import_terrain_mask_from_bytes(&bytes)
}

/// Decodes PNG or JPEG bytes into a normalized, area-downsampled [`ImportedTerrainMask`].
pub(crate) fn import_terrain_mask_from_bytes(
    bytes: &[u8],
) -> Result<ImportedMaskLoadResult, TerrainMaskImportError> {
    if (bytes.len() as u64) > MAX_SOURCE_IMAGE_FILE_BYTES {
        return Err(TerrainMaskImportError::FileTooLarge);
    }
    let img = image::load_from_memory(bytes)?;
    let (src_w, src_h) = img.dimensions();
    if src_w == 0
        || src_h == 0
        || src_w > MAX_SOURCE_IMAGE_EDGE_PX
        || src_h > MAX_SOURCE_IMAGE_EDGE_PX
    {
        return Err(TerrainMaskImportError::InvalidDimensions(src_w, src_h));
    }

    let luma = image_to_luma8(&img);
    let (dst_w, dst_h) = target_mask_dimensions(src_w, src_h);
    let resampled = resample_gray8(&luma, src_w as usize, src_h as usize, dst_w, dst_h);
    let mode = detect_mask_mode(&resampled);
    let mask = ImportedTerrainMask::from_gray8(dst_w, dst_h, &resampled, mode)?;
    let encoded_bytes = mask.raster_zlib_b64.len();
    Ok(ImportedMaskLoadResult {
        mask,
        source_size: [src_w, src_h],
        encoded_bytes,
    })
}

/// Converts any decoded image into 8-bit grayscale luminance (`alpha == 0` maps to ocean `0`).
fn image_to_luma8(img: &DynamicImage) -> Vec<u8> {
    match img {
        DynamicImage::ImageLuma8(buf) => buf.as_raw().clone(),
        DynamicImage::ImageLuma16(buf) => buf.as_raw().iter().map(|&v| (v >> 8) as u8).collect(),
        DynamicImage::ImageLumaA8(buf) => buf
            .pixels()
            .map(|p| ((u16::from(p.0[0]) * u16::from(p.0[1]) + 127) / 255) as u8)
            .collect(),
        DynamicImage::ImageLumaA16(buf) => buf
            .pixels()
            .map(|p| {
                let l = f64::from(p.0[0]) / 65_535.0;
                let a = f64::from(p.0[1]) / 65_535.0;
                (l * a * 255.0).round().clamp(0.0, 255.0) as u8
            })
            .collect(),
        DynamicImage::ImageRgb8(buf) => buf
            .pixels()
            .map(|p| rgb_bt709_luma(p.0[0], p.0[1], p.0[2]))
            .collect(),
        _ => {
            let rgba = img.to_rgba8();
            rgba.pixels()
                .map(|p| {
                    let l = f64::from(rgb_bt709_luma(p.0[0], p.0[1], p.0[2]));
                    let a = f64::from(p.0[3]) / 255.0;
                    (l * a).round().clamp(0.0, 255.0) as u8
                })
                .collect()
        }
    }
}

/// ITU-R BT.709 sRGB-weighted luminance (`0.2126 R + 0.7152 G + 0.0722 B`).
#[inline]
fn rgb_bt709_luma(r: u8, g: u8, b: u8) -> u8 {
    let l = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
    l.round().clamp(0.0, 255.0) as u8
}

/// Computes target authoritative raster dimensions inside `16..=512 × 8..=256`, preserving aspect.
fn target_mask_dimensions(src_w: u32, src_h: u32) -> (u16, u16) {
    let max_w = f64::from(*IMPORTED_MASK_WIDTH_RANGE.end());
    let max_h = f64::from(*IMPORTED_MASK_HEIGHT_RANGE.end());
    let min_w = f64::from(*IMPORTED_MASK_WIDTH_RANGE.start());
    let min_h = f64::from(*IMPORTED_MASK_HEIGHT_RANGE.start());
    let scale = (max_w / f64::from(src_w))
        .min(max_h / f64::from(src_h))
        .min(1.0);
    let dst_w = (f64::from(src_w) * scale).round().clamp(min_w, max_w) as u16;
    let dst_h = (f64::from(src_h) * scale).round().clamp(min_h, max_h) as u16;
    (dst_w, dst_h)
}

/// Resamples an 8-bit grayscale raster via exact area-box averaging (or bilinear when upscaling).
fn resample_gray8(src: &[u8], src_w: usize, src_h: usize, dst_w: u16, dst_h: u16) -> Vec<u8> {
    let dw = usize::from(dst_w);
    let dh = usize::from(dst_h);
    if src_w == dw && src_h == dh {
        return src.to_vec();
    }
    let mut out = vec![0u8; dw * dh];
    let scale_x = src_w as f64 / dw as f64;
    let scale_y = src_h as f64 / dh as f64;
    for dy in 0..dh {
        let y0 = dy as f64 * scale_y;
        let y1 = (dy + 1) as f64 * scale_y;
        let iy_start = (y0.floor() as usize).min(src_h - 1);
        let iy_end = ((y1.ceil() as usize).max(iy_start + 1)).min(src_h);
        for dx in 0..dw {
            let x0 = dx as f64 * scale_x;
            let x1 = (dx + 1) as f64 * scale_x;
            let ix_start = (x0.floor() as usize).min(src_w - 1);
            let ix_end = ((x1.ceil() as usize).max(ix_start + 1)).min(src_w);
            let mut acc = 0.0_f64;
            let mut w_sum = 0.0_f64;
            for iy in iy_start..iy_end {
                let wy = ((iy + 1) as f64).min(y1) - (iy as f64).max(y0);
                let wy = wy.max(1.0e-6);
                let row = iy * src_w;
                for ix in ix_start..ix_end {
                    let wx = ((ix + 1) as f64).min(x1) - (ix as f64).max(x0);
                    let weight = wy * wx.max(1.0e-6);
                    acc += f64::from(src[row + ix]) * weight;
                    w_sum += weight;
                }
            }
            out[dy * dw + dx] = (acc / w_sum.max(1.0e-9)).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Auto-detects whether an imported raster is a binary/contour silhouette or a continuous heightmap.
fn detect_mask_mode(gray: &[u8]) -> ImportedMaskMode {
    if gray.is_empty() {
        return ImportedMaskMode::ContourMask;
    }
    let mid_tones = gray.iter().filter(|&&v| (16..=239).contains(&v)).count();
    let mid_fraction = mid_tones as f64 / gray.len() as f64;
    if mid_fraction >= 0.12 {
        ImportedMaskMode::Heightmap
    } else {
        ImportedMaskMode::ContourMask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_png_luma8(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
        let img = image::GrayImage::from_raw(w, h, pixels.to_vec()).expect("gray image");
        let mut cursor = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageLuma8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");
        cursor.into_inner()
    }

    #[test]
    fn imports_oversized_binary_contour_png_and_downsamples_cleanly() {
        // 1024 x 512 binary map: northern hemisphere white (255), southern black (0).
        let (w, h) = (1024u32, 512u32);
        let mut pixels = vec![0u8; (w * h) as usize];
        for y in 0..(h / 2) {
            for x in 0..w {
                pixels[(y * w + x) as usize] = 255;
            }
        }
        let png = encode_test_png_luma8(w, h, &pixels);
        let loaded = import_terrain_mask_from_bytes(&png).expect("import binary contour");
        assert_eq!(loaded.source_size, [1024, 512]);
        assert_eq!(loaded.mask.width, 512);
        assert_eq!(loaded.mask.height, 256);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::ContourMask);
        let land_fraction = loaded
            .mask
            .estimate_spherical_land_fraction()
            .expect("land fraction");
        assert!((land_fraction - 0.5).abs() < 0.02);
        assert!(loaded.encoded_bytes < 4_096);
    }

    #[test]
    fn imports_16bit_grayscale_heightmap_png_as_heightmap_mode() {
        let (w, h) = (64u32, 32u32);
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let ramp = ((x + y) * 65_535 / (w + h)) as u16;
                pixels.push(ramp);
            }
        }
        let img = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_raw(w, h, pixels)
            .expect("luma16");
        let mut cursor = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageLuma16(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode 16-bit png");
        let loaded = import_terrain_mask_from_bytes(&cursor.into_inner()).expect("import 16-bit");
        assert_eq!(loaded.mask.width, 64);
        assert_eq!(loaded.mask.height, 32);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::Heightmap);
    }

    #[test]
    fn imports_rgba_transparent_cutout_mapping_transparent_pixels_to_ocean() {
        let (w, h) = (32u32, 16u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        // Left half opaque white land, right half fully transparent (RGB=255, A=0 -> ocean).
        for y in 0..h {
            for x in 0..w {
                let base = ((y * w + x) * 4) as usize;
                rgba[base] = 255;
                rgba[base + 1] = 255;
                rgba[base + 2] = 255;
                rgba[base + 3] = if x < w / 2 { 255 } else { 0 };
            }
        }
        let img = image::RgbaImage::from_raw(w, h, rgba).expect("rgba");
        let mut cursor = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode rgba png");
        let loaded = import_terrain_mask_from_bytes(&cursor.into_inner()).expect("import rgba");
        assert_eq!(loaded.mask.mode, ImportedMaskMode::ContourMask);
        let land_fraction = loaded
            .mask
            .estimate_spherical_land_fraction()
            .expect("land fraction");
        assert!((land_fraction - 0.5).abs() < 0.02);
    }
}
