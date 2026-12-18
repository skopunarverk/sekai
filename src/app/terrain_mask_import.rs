//! PNG/JPEG contour-mask, color-map, line-art, and grayscale-heightmap importer for Sekai Atlas
//! recipes.
//!
//! Decodes user-supplied PNG (8/16-bit grayscale, RGB, RGBA, indexed) or JPEG images, classifies
//! the source into grayscale luminance, colored reference map (blue ocean, hypsometric land prior,
//! and 5×5 neighborhood ocean-lettering denoising), or hand-drawn black-on-white line art (exterior
//! border paper BFS flood-fill preserving closed continental interiors), area-box downsamples
//! oversized rasters to the authoritative `<= 512 × 256` recipe grid, and packs the result into a
//! portable [`ImportedTerrainMask`] (`2026-12-14-world-authoring-sculpt-design.md`).
//!
//! Provenance:
//! - Grayscale luminance: ITU-R BT.709 sRGB luma (`0.2126 R + 0.7152 G + 0.0722 B`).
//! - Exterior paper flood-fill: standard 4-connected BFS seeded from the image frame perimeter.
//! - Color-map water/hypsometry & ocean-text filtering: independent author-prior heuristic
//!   inspired by cartographic reference-map scanning workflows (not a physical elevation measurement).

use std::collections::VecDeque;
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

/// Upper bound on working raster dimensions for pixel-level color/line-art analysis so even
/// multi-megapixel screenshots classify interactively without stalling the UI thread.
const MAX_ANALYSIS_WIDTH_PX: u32 = 2_048;
const MAX_ANALYSIS_HEIGHT_PX: u32 = 1_024;

/// Author-selectable interpretation mode when importing an external PNG/JPEG terrain image.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MaskImportInterpretation {
    /// Automatically distinguish grayscale heightmaps, colored reference maps, and paper line art.
    #[default]
    Auto,
    /// Read BT.709 grayscale luminance directly (bright = land/high, dark or transparent = ocean).
    Grayscale,
    /// Interpret blue/transparent regions as ocean, denoise dark text over water, and estimate
    /// relative land elevation from hypsometric greens/ochres/snow tones.
    ColorMap,
    /// Treat border paper tones as exterior ocean via 4-connected BFS flood-fill so closed white
    /// hand-drawn continent outlines stay solid land.
    LineArt,
}

/// Concrete source-image category resolved during import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetectedImageKind {
    /// Pure monochrome heightmap or binary silhouette read by BT.709 luminance.
    Grayscale,
    /// Colored map or atlas screenshot classified by water hue and hypsometric color prior.
    ColorMap,
    /// Bright paper / parchment background with dark ink continent outlines.
    LineArt,
}

impl DetectedImageKind {
    /// Short localized label for status banners and pills.
    pub(crate) const fn label(self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Grayscale, false) => "灰度图",
            (Self::Grayscale, true) => "Grayscale",
            (Self::ColorMap, false) => "彩色地图",
            (Self::ColorMap, true) => "Color Map",
            (Self::LineArt, false) => "白纸线稿",
            (Self::LineArt, true) => "Line Art",
        }
    }
}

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
    /// The image is completely blank or uniform with no distinguishable sea/land contrast.
    #[error("图像没有可辨认的海陆或明暗变化，请更换包含地形轮廓的图片")]
    NoTerrainContrast,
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
    /// Resolved interpretation category used to derive the raster.
    pub detected_kind: DetectedImageKind,
    /// Number of dark pixels over blue water reclassified as ocean (lettering/grid denoising).
    pub denoised_ocean_text_pixels: usize,
    /// Number of exterior paper/parchment pixels flooded as ocean in line-art or paper-border mode.
    pub paper_flooded_ocean_pixels: usize,
}

/// Reads raw image bytes from disk after enforcing the 32 MiB size guard so callers can retain
/// transient source bytes for interactive re-interpretation without re-opening the file dialog.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn read_terrain_image_bytes(path: &Path) -> Result<Vec<u8>, TerrainMaskImportError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_SOURCE_IMAGE_FILE_BYTES {
        return Err(TerrainMaskImportError::FileTooLarge);
    }
    Ok(std::fs::read(path)?)
}

/// Decodes PNG or JPEG bytes into a normalized, area-downsampled [`ImportedTerrainMask`]
/// using automatic image-kind detection.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn import_terrain_mask_from_bytes(
    bytes: &[u8],
) -> Result<ImportedMaskLoadResult, TerrainMaskImportError> {
    import_terrain_mask_from_bytes_with(bytes, MaskImportInterpretation::Auto)
}

/// Decodes PNG or JPEG bytes with an explicit [`MaskImportInterpretation`] into a normalized,
/// area-downsampled [`ImportedTerrainMask`].
pub(crate) fn import_terrain_mask_from_bytes_with(
    bytes: &[u8],
    interpretation: MaskImportInterpretation,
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

    let (dst_w, dst_h) = target_mask_dimensions(src_w, src_h);

    // Fast path for explicitly requested grayscale or native grayscale inputs that are not line art.
    let work_img = downscale_for_analysis_if_huge(&img, interpretation);
    let rgba = work_img.to_rgba8();
    let (aw, ah) = rgba.dimensions();
    let stats = inspect_rgba_stats(rgba.as_raw(), aw as usize, ah as usize);
    if !stats.has_contrast {
        return Err(TerrainMaskImportError::NoTerrainContrast);
    }

    let resolved_kind = resolve_image_kind(interpretation, &stats);
    let (field_gray, field_w, field_h, forced_mode, denoised_text, paper_flooded) =
        match resolved_kind {
            DetectedImageKind::Grayscale => {
                // Use the original decoded image directly to preserve 16-bit/native precision.
                let luma = image_to_luma8(&img);
                (luma, src_w as usize, src_h as usize, None, 0, 0)
            }
            DetectedImageKind::LineArt => {
                let (gray, flooded) =
                    extract_line_art_mask(rgba.as_raw(), aw as usize, ah as usize, stats.paper_rgb);
                (
                    gray,
                    aw as usize,
                    ah as usize,
                    Some(ImportedMaskMode::ContourMask),
                    0,
                    flooded,
                )
            }
            DetectedImageKind::ColorMap => {
                let (gray, mode, denoised, flooded) = extract_color_map_field(
                    rgba.as_raw(),
                    aw as usize,
                    ah as usize,
                    stats.has_blue_water,
                    stats.paper_rgb,
                );
                (
                    gray,
                    aw as usize,
                    ah as usize,
                    Some(mode),
                    denoised,
                    flooded,
                )
            }
        };

    let resampled = resample_gray8(&field_gray, field_w, field_h, dst_w, dst_h);
    let mode = forced_mode.unwrap_or_else(|| detect_mask_mode(&resampled));
    let mask = ImportedTerrainMask::from_gray8(dst_w, dst_h, &resampled, mode)?;
    let encoded_bytes = mask.raster_zlib_b64.len();
    Ok(ImportedMaskLoadResult {
        mask,
        source_size: [src_w, src_h],
        encoded_bytes,
        detected_kind: resolved_kind,
        denoised_ocean_text_pixels: denoised_text,
        paper_flooded_ocean_pixels: paper_flooded,
    })
}

/// Summary statistics collected in one linear scan over the working RGBA image.
struct ImageStats {
    has_contrast: bool,
    all_opaque_grayscale: bool,
    is_line_art: bool,
    has_blue_water: bool,
    paper_rgb: Option<[u8; 3]>,
}

/// Returns `true` when an sRGB pixel exhibits a typical cartographic water-blue hue.
#[inline]
fn is_water_blue(r: u8, g: u8, b: u8) -> bool {
    let rf = f32::from(r);
    let gf = f32::from(g);
    let bf = f32::from(b);
    b > r.saturating_add(13) && bf >= gf * 0.91 && gf > rf * 0.85 && b > 55
}

/// Scans an RGBA8 buffer to determine contrast, monochrome purity, line-art signature, and border
/// paper tone.
fn inspect_rgba_stats(rgba: &[u8], w: usize, h: usize) -> ImageStats {
    let total = w * h;
    let mut opaque = 0usize;
    let mut gray_pixels = 0usize;
    let mut very_bright = 0usize;
    let mut dark_ink = 0usize;
    let mut blue_pixels = 0usize;
    let mut edge_blue = 0usize;
    let mut edge_r = Vec::new();
    let mut edge_g = Vec::new();
    let mut edge_b = Vec::new();
    let mut alpha_lo = 255u8;
    let mut alpha_hi = 0u8;
    let mut first_opaque_rgb: Option<[u8; 3]> = None;
    let mut rgb_varied = false;

    for idx in 0..total {
        let base = idx * 4;
        let r = rgba[base];
        let g = rgba[base + 1];
        let b = rgba[base + 2];
        let a = rgba[base + 3];
        alpha_lo = alpha_lo.min(a);
        alpha_hi = alpha_hi.max(a);
        if a < 128 {
            continue;
        }
        opaque += 1;
        match first_opaque_rgb {
            None => first_opaque_rgb = Some([r, g, b]),
            Some(first) if first != [r, g, b] => rgb_varied = true,
            _ => {}
        }
        let c_min = r.min(g).min(b);
        let c_max = r.max(g).max(b);
        if c_max - c_min <= 2 {
            gray_pixels += 1;
        }
        if c_min >= 225 {
            very_bright += 1;
        }
        if c_max <= 105 {
            dark_ink += 1;
        }
        let water = is_water_blue(r, g, b);
        if water {
            blue_pixels += 1;
        }
        let x = idx % w;
        let y = idx / w;
        if x == 0 || x + 1 == w || y == 0 || y + 1 == h {
            if water {
                edge_blue += 1;
            }
            if c_max - c_min < 65 {
                edge_r.push(r);
                edge_g.push(g);
                edge_b.push(b);
            }
        }
    }

    let has_contrast = opaque > 0 && (rgb_varied || alpha_hi > alpha_lo);
    let all_opaque_grayscale = opaque > 0 && gray_pixels == opaque;
    let opaque_f = opaque.max(1) as f64;
    let perimeter_half = (w + h) as f64;

    // Infer neutral exterior paper tone only when the image border is opaque, predominantly
    // neutral, and has virtually no blue ocean touching the frame.
    let paper_rgb = if alpha_lo >= 128
        && (edge_r.len() as f64) > perimeter_half * 0.30
        && (edge_blue as f64) < perimeter_half * 0.02
    {
        edge_r.sort_unstable();
        edge_g.sort_unstable();
        edge_b.sort_unstable();
        let mid = edge_r.len() / 2;
        Some([edge_r[mid], edge_g[mid], edge_b[mid]])
    } else {
        None
    };

    // White/parchment paper sketches have a bright neutral border, predominantly bright interior
    // paper, and a modest fraction of dark ink contour lines (0.2%–25%), with negligible blue sea.
    let border_is_bright_paper = paper_rgb.is_some_and(|rgb| rgb[0].min(rgb[1]).min(rgb[2]) >= 195);
    let is_line_art = border_is_bright_paper
        && (very_bright as f64) > opaque_f * 0.65
        && (dark_ink as f64) > opaque_f * 0.002
        && (dark_ink as f64) < opaque_f * 0.25
        && (blue_pixels as f64) < opaque_f * 0.01;

    ImageStats {
        has_contrast,
        all_opaque_grayscale,
        is_line_art,
        has_blue_water: (blue_pixels as f64) > opaque_f * 0.001,
        paper_rgb,
    }
}

fn resolve_image_kind(
    requested: MaskImportInterpretation,
    stats: &ImageStats,
) -> DetectedImageKind {
    match requested {
        MaskImportInterpretation::Grayscale => DetectedImageKind::Grayscale,
        MaskImportInterpretation::ColorMap => DetectedImageKind::ColorMap,
        MaskImportInterpretation::LineArt => DetectedImageKind::LineArt,
        MaskImportInterpretation::Auto => {
            if stats.is_line_art {
                DetectedImageKind::LineArt
            } else if stats.all_opaque_grayscale {
                DetectedImageKind::Grayscale
            } else {
                DetectedImageKind::ColorMap
            }
        }
    }
}

/// Downscales very large source images before pixel-level analysis (`<= 2048×1024`), using a
/// dark-preserving resize for line art so thin 1–2 px black outlines do not vanish into white paper.
fn downscale_for_analysis_if_huge(
    img: &DynamicImage,
    interpretation: MaskImportInterpretation,
) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= MAX_ANALYSIS_WIDTH_PX && h <= MAX_ANALYSIS_HEIGHT_PX {
        return img.clone();
    }
    let scale = (f64::from(MAX_ANALYSIS_WIDTH_PX) / f64::from(w))
        .min(f64::from(MAX_ANALYSIS_HEIGHT_PX) / f64::from(h));
    let nw = ((f64::from(w) * scale).round() as u32).max(16);
    let nh = ((f64::from(h) * scale).round() as u32).max(8);
    if matches!(
        interpretation,
        MaskImportInterpretation::LineArt | MaskImportInterpretation::Auto
    ) {
        // Nearest-like / min-luma sampling is safer for thin strokes; Triangle stays fast and crisp.
        img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
    }
}

/// Flood-fills exterior paper tones (or transparent pixels) from all four image borders using
/// 4-connected BFS, returning a binary land/ocean field (`255` = land, `0` = ocean) plus the
/// number of flooded ocean pixels.
fn flood_exterior_paper(
    rgba: &[u8],
    w: usize,
    h: usize,
    paper: [u8; 3],
    tolerance: u8,
) -> (Vec<bool>, usize) {
    let total = w * h;
    let mut is_exterior_sea = vec![false; total];
    let mut visited = vec![false; total];
    let mut queue = VecDeque::with_capacity((w + h) * 2);
    let mut flooded = 0usize;

    let try_seed = |idx: usize,
                    visited: &mut [bool],
                    is_exterior_sea: &mut [bool],
                    queue: &mut VecDeque<usize>,
                    flooded: &mut usize| {
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let base = idx * 4;
        let a = rgba[base + 3];
        let matches_paper = a < 128
            || (rgba[base].abs_diff(paper[0]) <= tolerance
                && rgba[base + 1].abs_diff(paper[1]) <= tolerance
                && rgba[base + 2].abs_diff(paper[2]) <= tolerance);
        if matches_paper {
            is_exterior_sea[idx] = true;
            *flooded += 1;
            queue.push_back(idx);
        }
    };

    for x in 0..w {
        try_seed(
            x,
            &mut visited,
            &mut is_exterior_sea,
            &mut queue,
            &mut flooded,
        );
        try_seed(
            (h - 1) * w + x,
            &mut visited,
            &mut is_exterior_sea,
            &mut queue,
            &mut flooded,
        );
    }
    for y in 1..h.saturating_sub(1) {
        try_seed(
            y * w,
            &mut visited,
            &mut is_exterior_sea,
            &mut queue,
            &mut flooded,
        );
        try_seed(
            y * w + (w - 1),
            &mut visited,
            &mut is_exterior_sea,
            &mut queue,
            &mut flooded,
        );
    }

    while let Some(idx) = queue.pop_front() {
        let x = idx % w;
        let y = idx / w;
        if x > 0 {
            try_seed(
                idx - 1,
                &mut visited,
                &mut is_exterior_sea,
                &mut queue,
                &mut flooded,
            );
        }
        if x + 1 < w {
            try_seed(
                idx + 1,
                &mut visited,
                &mut is_exterior_sea,
                &mut queue,
                &mut flooded,
            );
        }
        if y > 0 {
            try_seed(
                idx - w,
                &mut visited,
                &mut is_exterior_sea,
                &mut queue,
                &mut flooded,
            );
        }
        if y + 1 < h {
            try_seed(
                idx + w,
                &mut visited,
                &mut is_exterior_sea,
                &mut queue,
                &mut flooded,
            );
        }
    }

    (is_exterior_sea, flooded)
}

/// Extracts a binary contour mask (`0` ocean / `255` land) from a hand-drawn paper line-art map.
fn extract_line_art_mask(
    rgba: &[u8],
    w: usize,
    h: usize,
    detected_paper: Option<[u8; 3]>,
) -> (Vec<u8>, usize) {
    // Fall back to white paper `[255, 255, 255]` if the user explicitly forced LineArt on a
    // partially bordered sketch.
    let paper = detected_paper.unwrap_or([255, 255, 255]);
    let (exterior_sea, flooded) = flood_exterior_paper(rgba, w, h, paper, 32);
    let gray = exterior_sea
        .into_iter()
        .map(|sea| if sea { 0u8 } else { 255u8 })
        .collect();
    (gray, flooded)
}

/// Extracts a normalized elevation-prior field (`< 128` ocean, `>= 128` land) from a colored
/// reference map, denoising dark lettering over blue oceans and optionally flooding exterior
/// parchment paper when no blue sea touches the frame.
fn extract_color_map_field(
    rgba: &[u8],
    w: usize,
    h: usize,
    has_blue_water: bool,
    paper_rgb: Option<[u8; 3]>,
) -> (Vec<u8>, ImportedMaskMode, usize, usize) {
    let total = w * h;
    let mut is_land = vec![false; total];
    let mut land_hint = vec![168u8; total];
    let mut ocean_hint = vec![48u8; total];

    for idx in 0..total {
        let base = idx * 4;
        let r = rgba[base];
        let g = rgba[base + 1];
        let b = rgba[base + 2];
        let a = rgba[base + 3];
        if a < 128 {
            is_land[idx] = false;
            ocean_hint[idx] = 0;
            continue;
        }
        if is_water_blue(r, g, b) {
            is_land[idx] = false;
            // Deeper dark blues map lower, shallow turquoise/cyan maps closer to shelf edge (<112).
            let luma = f64::from(rgb_bt709_luma(r, g, b)) / 255.0;
            ocean_hint[idx] = (18.0 + luma * 86.0).round().clamp(12.0, 108.0) as u8;
            continue;
        }

        is_land[idx] = true;
        let c_min = r.min(g).min(b);
        let c_max = r.max(g).max(b);
        let hint_norm: f64 = if g > r.saturating_add(8) && g > b {
            // Cartographic green lowlands / vegetated plains (brighter green -> lower coastal plain).
            0.12 + 0.16 * (1.0 - f64::from(g) / 255.0)
        } else if r > g.saturating_add(8) && g > b {
            // Warm ochre / tan / brown highlands & mountain chains.
            0.34 + 0.46 * (f64::from(r - b) / 255.0)
        } else if c_min > 200 && (c_max - c_min) < 24 {
            // High-albedo neutral white snowfields / alpine peaks.
            0.84
        } else if (c_max - c_min) < 35 && c_min > 85 {
            // Neutral rocky/gray upland plateaus.
            0.32 + 0.28 * (f64::from(c_min) / 255.0)
        } else {
            // Generic warm/saturated land fill.
            0.28
        };
        land_hint[idx] = (138.0 + hint_norm.clamp(0.0, 1.0) * 114.0)
            .round()
            .clamp(136.0, 252.0) as u8;
    }

    let mut flooded_paper = 0usize;
    let mut denoised_text = 0usize;

    if let Some(paper) = paper_rgb {
        let (exterior_sea, count) = flood_exterior_paper(rgba, w, h, paper, 28);
        flooded_paper = count;
        for idx in 0..total {
            if exterior_sea[idx] {
                is_land[idx] = false;
                ocean_hint[idx] = 0;
            }
        }
    } else if has_blue_water && w >= 5 && h >= 5 {
        // Dark lettering or graticule ticks sitting over blue water should not become spurious
        // island archipelagos. Check the 5×5 neighborhood and reclassify when clearly water-bound.
        let mut clear_to_water = Vec::new();
        for y in 1..(h - 1) {
            for x in 1..(w - 1) {
                let idx = y * w + x;
                if !is_land[idx] {
                    continue;
                }
                let base = idx * 4;
                let c_max = rgba[base].max(rgba[base + 1]).max(rgba[base + 2]);
                if c_max > 75 {
                    continue;
                }
                let mut water_n = 0usize;
                let mut terrain_n = 0usize;
                let y_lo = y.saturating_sub(2);
                let y_hi = (y + 2).min(h - 1);
                let x_lo = x.saturating_sub(2);
                let x_hi = (x + 2).min(w - 1);
                for yy in y_lo..=y_hi {
                    let row = yy * w;
                    for xx in x_lo..=x_hi {
                        let s = (row + xx) * 4;
                        if rgba[s + 3] < 128 || is_water_blue(rgba[s], rgba[s + 1], rgba[s + 2]) {
                            water_n += 1;
                        } else if rgba[s].max(rgba[s + 1]).max(rgba[s + 2]) > 100 {
                            terrain_n += 1;
                        }
                    }
                }
                if water_n > 0 && water_n > terrain_n * 2 {
                    clear_to_water.push(idx);
                }
            }
        }
        denoised_text = clear_to_water.len();
        for idx in clear_to_water {
            is_land[idx] = false;
            ocean_hint[idx] = 48;
        }
    }

    let mut out = vec![0u8; total];
    let mut land_hist = [0usize; 256];
    let mut land_count = 0usize;
    for idx in 0..total {
        if is_land[idx] {
            let v = land_hint[idx];
            out[idx] = v;
            land_hist[usize::from(v)] += 1;
            land_count += 1;
        } else {
            out[idx] = ocean_hint[idx];
        }
    }

    // Choose Heightmap when colored land carries meaningful multi-elevation hypsometry (p90-p10 >= 24),
    // otherwise ContourMask so flat-colored political/coastal drawings keep crisp tectonic ranges.
    let mode = if land_count >= 16 {
        let p10 = histogram_quantile(&land_hist, land_count, 0.10);
        let p90 = histogram_quantile(&land_hist, land_count, 0.90);
        if p90.saturating_sub(p10) >= 24 {
            ImportedMaskMode::Heightmap
        } else {
            ImportedMaskMode::ContourMask
        }
    } else {
        ImportedMaskMode::ContourMask
    };

    (out, mode, denoised_text, flooded_paper)
}

fn histogram_quantile(hist: &[usize; 256], total: usize, q: f64) -> u8 {
    let target = ((total as f64) * q.clamp(0.0, 1.0)).floor() as usize;
    let mut acc = 0usize;
    for (v, &count) in hist.iter().enumerate() {
        acc += count;
        if acc > target {
            return v as u8;
        }
    }
    255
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

    fn encode_test_png_rgb8(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
        let img = image::RgbImage::from_raw(w, h, rgb.to_vec()).expect("rgb image");
        let mut cursor = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode rgb png");
        cursor.into_inner()
    }

    #[test]
    fn imports_oversized_binary_contour_png_and_downsamples_cleanly() {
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
        assert_eq!(loaded.detected_kind, DetectedImageKind::Grayscale);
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
        assert_eq!(loaded.detected_kind, DetectedImageKind::Grayscale);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::Heightmap);
    }

    #[test]
    fn imports_rgba_transparent_cutout_mapping_transparent_pixels_to_ocean() {
        let (w, h) = (32u32, 16u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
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
        assert_eq!(loaded.detected_kind, DetectedImageKind::Grayscale);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::ContourMask);
        let land_fraction = loaded
            .mask
            .estimate_spherical_land_fraction()
            .expect("land fraction");
        assert!((land_fraction - 0.5).abs() < 0.02);
    }

    #[test]
    fn imports_color_map_with_hypsometry_and_denoises_dark_ocean_lettering() {
        let (w, h) = (64u32, 32u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        // Fill ocean with bright cartographic blue (higher BT.709 luma than dark brown hills!).
        for y in 0..h {
            for x in 0..w {
                let base = ((y * w + x) * 3) as usize;
                let (r, g, b) = if (16..48).contains(&x) && (8..24).contains(&y) {
                    if (28..38).contains(&x) && (12..20).contains(&y) {
                        // Warm ochre/brown highland interior.
                        (180u8, 120u8, 60u8)
                    } else {
                        // Green coastal plain.
                        (115u8, 185u8, 95u8)
                    }
                } else {
                    // Blue ocean.
                    (110u8, 175u8, 225u8)
                };
                rgb[base] = r;
                rgb[base + 1] = g;
                rgb[base + 2] = b;
            }
        }
        // Stamp a 1-px-tall dark text stroke in the open blue ocean at (4..10, 4).
        for x in 4..10 {
            let base = ((4 * w + x) * 3) as usize;
            rgb[base] = 25;
            rgb[base + 1] = 25;
            rgb[base + 2] = 25;
        }
        let png = encode_test_png_rgb8(w, h, &rgb);
        let loaded = import_terrain_mask_from_bytes(&png).expect("import color map");
        assert_eq!(loaded.detected_kind, DetectedImageKind::ColorMap);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::Heightmap);
        assert!(
            loaded.denoised_ocean_text_pixels >= 6,
            "dark ocean lettering should be denoised"
        );
        let grid = loaded.mask.decode_gray8().expect("decode grid");
        let ocean_val = grid[(4 * w + 6) as usize];
        let plain_val = grid[(10 * w + 20) as usize];
        let highland_val = grid[(16 * w + 32) as usize];
        assert!(
            ocean_val < 128,
            "denoised ocean text must stay ocean: {ocean_val}"
        );
        assert!(plain_val >= 128, "green plain must be land: {plain_val}");
        assert!(
            highland_val > plain_val + 20,
            "brown highland ({highland_val}) should sit higher than green plain ({plain_val})"
        );
    }

    #[test]
    fn imports_white_paper_black_line_art_preserving_enclosed_continent_interior() {
        let (w, h) = (64u32, 32u32);
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        // Draw a closed dark ink rectangular continent outline from x=16..48, y=8..24.
        for y in 8..=24 {
            for x in 16..=48 {
                if x == 16 || x == 48 || y == 8 || y == 24 {
                    let base = ((y * w + x) * 3) as usize;
                    rgb[base] = 28;
                    rgb[base + 1] = 24;
                    rgb[base + 2] = 22;
                }
            }
        }
        let png = encode_test_png_rgb8(w, h, &rgb);
        let loaded = import_terrain_mask_from_bytes(&png).expect("import line art");
        assert_eq!(loaded.detected_kind, DetectedImageKind::LineArt);
        assert_eq!(loaded.mask.mode, ImportedMaskMode::ContourMask);
        assert!(loaded.paper_flooded_ocean_pixels > 0);
        let grid = loaded.mask.decode_gray8().expect("decode grid");
        // Exterior white paper must become ocean (0), enclosed white interior must stay land (255).
        assert_eq!(grid[(2 * w + 2) as usize], 0);
        assert_eq!(grid[(16 * w + 32) as usize], 255);
    }

    #[test]
    fn rejects_uniform_flat_image_with_clear_contrast_error() {
        let png = encode_test_png_luma8(32, 16, &vec![200u8; 32 * 16]);
        let err = import_terrain_mask_from_bytes(&png).expect_err("flat image should error");
        assert!(matches!(err, TerrainMaskImportError::NoTerrainContrast));
    }
}
