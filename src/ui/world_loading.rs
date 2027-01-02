//! Theme-adaptive Equal Earth world-formation loading view.
//!
//! Renders a sunlit (Light) or twilight (Dark) cartographic Equal Earth mosaic
//! that assembles from center outward over a live Equal Earth graticule while
//! a spherical world build is pending. All color tokens live in
//! [`crate::view::palette`] as the single source of truth.

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::OnceLock;
use std::time::Duration;

use egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Label, Layout, Pos2, Rect, RichText, Sense,
    Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, UiBuilder, WidgetText,
};

use crate::view::{
    SphericalProjection, SphericalProjectionKind, WorldLoadingPalette, WORLD_LOADING_PALETTE_DARK,
    WORLD_LOADING_PALETTE_LIGHT,
};

const WORLD_LOADING_PIECE_COUNT: usize = 20;
const WORLD_LOADING_OUTLINE_LATITUDE_STEPS: usize = 24;
const GRATICULE_SAMPLE_STEPS: usize = 28;
const GRATICULE_PARALLELS_DEG: [f64; 5] = [-60.0, -30.0, 0.0, 30.0, 60.0];
const GRATICULE_MERIDIANS_DEG: [f64; 5] = [-120.0, -60.0, 0.0, 60.0, 120.0];

// Calm 3.00 s cycle aligned with Material 3 medium-3 / Fluent Motion pacing.
const WORLD_LOADING_TRANSITION_SECONDS: f64 = 0.36;
const WORLD_LOADING_STAGGER_WINDOW_SECONDS: f64 = 0.76;
const WORLD_LOADING_HOLD_SECONDS: f64 = 0.76;
const WORLD_LOADING_ASSEMBLY_END_SECONDS: f64 =
    WORLD_LOADING_STAGGER_WINDOW_SECONDS + WORLD_LOADING_TRANSITION_SECONDS;
const WORLD_LOADING_EXIT_START_SECONDS: f64 =
    WORLD_LOADING_ASSEMBLY_END_SECONDS + WORLD_LOADING_HOLD_SECONDS;
const WORLD_LOADING_CYCLE_SECONDS: f64 = WORLD_LOADING_EXIT_START_SECONDS
    + WORLD_LOADING_STAGGER_WINDOW_SECONDS
    + WORLD_LOADING_TRANSITION_SECONDS;

const WORLD_LOADING_TRAVEL_VIEWBOX_UNITS: f32 = 16.0;
const WORLD_LOADING_SCALE_INSET: f32 = 0.07;
const WORLD_LOADING_PROJECTION_HEIGHT_FRACTION: f64 = 0.8;
const WORLD_LOADING_VIEWBOX_WIDTH: f32 = 1_000.0;
const WORLD_LOADING_VIEWBOX_HEIGHT: f32 = 500.0;
const CLIP_CROSS_EPSILON: f32 =
    f32::EPSILON * WORLD_LOADING_VIEWBOX_WIDTH * WORLD_LOADING_VIEWBOX_HEIGHT;

const OUTER_FRAME_SCALE_X: f32 = 1.018;
const OUTER_FRAME_SCALE_Y: f32 = 1.036;
const CARDINAL_TICK_VIEWBOX_UNITS: f32 = 14.0;
const CARDINAL_DOT_RADIUS_POINTS: f32 = 2.4;

const MAP_WIDTH_FRACTION: f32 = 0.76;
const MAP_MAX_WIDTH_POINTS: f32 = 860.0;
const STAGE_PADDING_HEIGHT_FRACTION: f32 = 0.045;
const STAGE_PADDING_MIN_POINTS: f32 = 22.0;
const STAGE_PADDING_MAX_POINTS: f32 = 48.0;
const COMPACT_VIEWPORT_HEIGHT_POINTS: f32 = 640.0;
const COMPACT_STAGE_PADDING_POINTS: f32 = 14.0;
const COPY_GAP_HEIGHT_FRACTION: f32 = 0.024;
const COPY_GAP_MIN_POINTS: f32 = 12.0;
const COPY_GAP_MAX_POINTS: f32 = 22.0;
const COMPACT_COPY_GAP_POINTS: f32 = 8.0;

const EYEBROW_FONT_SIZE: f32 = 10.0;
const EYEBROW_PILL_PAD_Y: f32 = 4.0;
const EYEBROW_BOTTOM_GAP_POINTS: f32 = 10.0;
const TITLE_VIEWPORT_WIDTH_FRACTION: f32 = 0.026;
const TITLE_MIN_FONT_SIZE: f32 = 24.0;
const TITLE_MAX_FONT_SIZE: f32 = 34.0;
const TRACK_TOP_GAP_POINTS: f32 = 12.0;
const TRACK_WIDTH_POINTS: f32 = 168.0;
const TRACK_HEIGHT_POINTS: f32 = 3.5;
const TRACK_BAR_FRACTION: f32 = 0.30;
const CLOCK_TOP_GAP_POINTS: f32 = 12.0;
const CLOCK_FONT_SIZE: f32 = 12.5;
const CLOCK_PILL_PAD_Y: f32 = 4.0;
const PROCESS_TOP_GAP_POINTS: f32 = 9.0;
const PROCESS_FONT_SIZE: f32 = 11.5;
const CANCEL_TOP_GAP_POINTS: f32 = 12.0;
const CANCEL_BUTTON_HEIGHT_POINTS: f32 = 26.0;

const MAP_SURFACE_ALPHA_LIGHT: f32 = 0.92;
const MAP_SURFACE_ALPHA_DARK: f32 = 0.86;
const GRATICULE_UNDER_MINOR_ALPHA: f32 = 0.28;
const GRATICULE_UNDER_MAJOR_ALPHA: f32 = 0.44;
const GRATICULE_OVER_MINOR_ALPHA: f32 = 0.08;
const GRATICULE_OVER_MAJOR_ALPHA: f32 = 0.14;
const GRATICULE_MINOR_WIDTH_POINTS: f32 = 0.85;
const GRATICULE_MAJOR_WIDTH_POINTS: f32 = 1.1;
const MAP_OUTLINE_ALPHA: f32 = 0.62;
const MAP_OUTLINE_WIDTH_POINTS: f32 = 1.5;
const OUTER_FRAME_ALPHA: f32 = 0.22;
const OUTER_FRAME_WIDTH_POINTS: f32 = 0.9;
const CARDINAL_TICK_ALPHA: f32 = 0.45;
const MAP_PIECE_SEAM_ALPHA: f32 = 0.90;
const MAP_PIECE_SEAM_WIDTH_POINTS: f32 = 1.75;
const SHIMMER_START_SECONDS: f64 = 0.55;
const SHIMMER_DURATION_SECONDS: f64 = 1.75;
const SHIMMER_BAND_WIDTH_VIEWBOX: f32 = 150.0;
const SHIMMER_MAX_LIFT: f32 = 0.14;

const REPAINT_INTERVAL: Duration = Duration::from_millis(16);
const AMBIENT_GLOW_LAYER_COUNT: usize = 18;
const AMBIENT_TOTAL_ALPHA_LIGHT: f32 = 0.09;
const AMBIENT_TOTAL_ALPHA_DARK: f32 = 0.13;

fn eyebrow() -> &'static str {
    crate::ui::i18n::tr("世界生成引擎", "WORLD FORMATION ENGINE")
}
fn active_title() -> &'static str {
    crate::ui::i18n::tr("世界正在成形", "Shaping Your World")
}
fn cancelling_title() -> &'static str {
    crate::ui::i18n::tr("正在取消构建", "Cancelling Build")
}
fn process_copy() -> &'static str {
    crate::ui::i18n::tr(
        "构筑地表 · 求解海陆 · 发布新世界",
        "Sculpting terrain · Solving climate & hydrology · Publishing atlas",
    )
}
fn cancel_button_label(cancelling: bool) -> &'static str {
    if cancelling {
        crate::ui::i18n::tr("正在取消…", "Cancelling…")
    } else {
        crate::ui::i18n::tr("取消生成", "Cancel Build")
    }
}

#[derive(Debug, Clone, Copy)]
struct LoadingPiece {
    vertices: &'static [usize],
    tone: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LoadingPieceFrame {
    opacity: f32,
    travel: f32,
    scale: f32,
}

struct LoadingProjectionGeometry {
    outline: Vec<[f32; 2]>,
    outer_frame: Vec<[f32; 2]>,
    parallels: Vec<(bool, Vec<[f32; 2]>)>,
    meridians: Vec<(bool, Vec<[f32; 2]>)>,
    cardinal_ticks: [([f32; 2], [f32; 2]); 4],
    equator_anchors: [[f32; 2]; 2],
}

static PROJECTION_GEOMETRY: OnceLock<LoadingProjectionGeometry> = OnceLock::new();

const WORLD_LOADING_VERTICES: [[f32; 2]; 42] = [
    [0.0, 0.0],
    [429.46, 308.59],
    [413.82, 267.92],
    [459.79, 161.84],
    [555.1, 153.17],
    [610.62, 253.11],
    [569.52, 330.47],
    [400.31, 500.0],
    [396.28, 500.0],
    [386.07, 395.36],
    [590.74, 382.82],
    [405.76, 88.91],
    [277.88, 224.23],
    [269.99, 203.36],
    [299.18, 135.25],
    [710.72, 131.29],
    [739.09, 190.39],
    [714.38, 236.89],
    [595.81, 85.32],
    [412.97, 0.0],
    [591.32, 0.0],
    [764.66, 327.39],
    [760.59, 351.17],
    [610.8, 403.6],
    [226.8, 342.27],
    [224.66, 330.67],
    [632.22, 500.0],
    [216.53, 0.0],
    [772.5, 0.0],
    [835.0, 500.0],
    [155.56, 500.0],
    [47.3, 0.0],
    [168.4, 168.2],
    [897.75, 276.69],
    [821.12, 170.59],
    [930.3, 0.0],
    [113.61, 277.79],
    [1_000.0, 306.76],
    [1_000.0, 500.0],
    [0.0, 500.0],
    [0.0, 301.29],
    [1_000.0, 0.0],
];

// Shared indices keep every tessellation seam as one geometric fact. Array order
// is the approved center-out animation order.
const WORLD_LOADING_PIECES: [LoadingPiece; WORLD_LOADING_PIECE_COUNT] = [
    LoadingPiece {
        vertices: &[1, 2, 3, 4, 5, 6],
        tone: 0,
    },
    LoadingPiece {
        vertices: &[7, 8, 9, 1, 6, 10],
        tone: 1,
    },
    LoadingPiece {
        vertices: &[11, 3, 2, 12, 13, 14],
        tone: 2,
    },
    LoadingPiece {
        vertices: &[15, 16, 17, 5, 4, 18],
        tone: 3,
    },
    LoadingPiece {
        vertices: &[19, 20, 18, 4, 3, 11],
        tone: 4,
    },
    LoadingPiece {
        vertices: &[10, 6, 5, 17, 21, 22, 23],
        tone: 5,
    },
    LoadingPiece {
        vertices: &[2, 1, 9, 24, 25, 12],
        tone: 6,
    },
    LoadingPiece {
        vertices: &[26, 7, 10, 23],
        tone: 0,
    },
    LoadingPiece {
        vertices: &[27, 19, 11, 14],
        tone: 1,
    },
    LoadingPiece {
        vertices: &[20, 28, 15, 18],
        tone: 2,
    },
    LoadingPiece {
        vertices: &[29, 26, 23, 22],
        tone: 3,
    },
    LoadingPiece {
        vertices: &[8, 30, 24, 9],
        tone: 4,
    },
    LoadingPiece {
        vertices: &[31, 27, 14, 13, 32],
        tone: 5,
    },
    LoadingPiece {
        vertices: &[33, 21, 17, 16, 34],
        tone: 6,
    },
    LoadingPiece {
        vertices: &[28, 35, 34, 16, 15],
        tone: 0,
    },
    LoadingPiece {
        vertices: &[13, 12, 25, 36, 32],
        tone: 1,
    },
    LoadingPiece {
        vertices: &[37, 38, 29, 22, 21, 33],
        tone: 2,
    },
    LoadingPiece {
        vertices: &[25, 24, 30, 39, 40, 36],
        tone: 3,
    },
    LoadingPiece {
        vertices: &[0, 31, 32, 36, 40],
        tone: 4,
    },
    LoadingPiece {
        vertices: &[35, 41, 37, 33, 34],
        tone: 5,
    },
];

/// Renders the theme-adaptive Equal Earth world-formation loading screen and
/// returns `true` when the user initiates cancellation on this frame.
pub(crate) fn show_world_loading(
    ui: &mut Ui,
    elapsed: Duration,
    reduce_motion: bool,
    cancelling: bool,
) -> bool {
    ui.ctx().request_repaint_after(REPAINT_INTERVAL);

    let dark_mode = ui.visuals().dark_mode;
    let palette = if dark_mode {
        &WORLD_LOADING_PALETTE_DARK
    } else {
        &WORLD_LOADING_PALETTE_LIGHT
    };

    let available = ui.available_size();
    let (viewport, _) = ui.allocate_exact_size(available, Sense::hover());
    let painter = ui.painter_at(viewport);
    painter.rect_filled(viewport, 0.0, opaque(palette.background));

    let title_size = (viewport.width() * TITLE_VIEWPORT_WIDTH_FRACTION)
        .clamp(TITLE_MIN_FONT_SIZE, TITLE_MAX_FONT_SIZE);
    let status_height = ui.fonts(|fonts| {
        (fonts.row_height(&FontId::proportional(EYEBROW_FONT_SIZE)) + 2.0 * EYEBROW_PILL_PAD_Y)
            + EYEBROW_BOTTOM_GAP_POINTS
            + fonts.row_height(&FontId::proportional(title_size))
            + TRACK_TOP_GAP_POINTS
            + TRACK_HEIGHT_POINTS
            + CLOCK_TOP_GAP_POINTS
            + (fonts.row_height(&FontId::monospace(CLOCK_FONT_SIZE)) + 2.0 * CLOCK_PILL_PAD_Y)
            + PROCESS_TOP_GAP_POINTS
            + fonts.row_height(&FontId::proportional(PROCESS_FONT_SIZE))
            + CANCEL_TOP_GAP_POINTS
            + CANCEL_BUTTON_HEIGHT_POINTS
    });
    let compact = viewport.height() <= COMPACT_VIEWPORT_HEIGHT_POINTS;
    let stage_padding = if compact {
        COMPACT_STAGE_PADDING_POINTS
    } else {
        (viewport.height() * STAGE_PADDING_HEIGHT_FRACTION)
            .clamp(STAGE_PADDING_MIN_POINTS, STAGE_PADDING_MAX_POINTS)
    };
    let copy_gap = if compact {
        COMPACT_COPY_GAP_POINTS
    } else {
        (viewport.height() * COPY_GAP_HEIGHT_FRACTION)
            .clamp(COPY_GAP_MIN_POINTS, COPY_GAP_MAX_POINTS)
    };
    let map_height_limit =
        (viewport.height() - 2.0 * stage_padding - status_height - copy_gap).max(1.0);
    let map_width = (viewport.width() * MAP_WIDTH_FRACTION)
        .min(MAP_MAX_WIDTH_POINTS)
        .min(map_height_limit * (WORLD_LOADING_VIEWBOX_WIDTH / WORLD_LOADING_VIEWBOX_HEIGHT))
        .max(1.0);
    let map_size = vec2(
        map_width,
        map_width * WORLD_LOADING_VIEWBOX_HEIGHT / WORLD_LOADING_VIEWBOX_WIDTH,
    );
    let group_height = map_size.y + copy_gap + status_height;
    let group_top = (viewport.center().y - group_height * 0.5).max(viewport.top() + stage_padding);
    let map_rect = Rect::from_min_size(
        pos2(viewport.center().x - map_size.x * 0.5, group_top),
        map_size,
    );

    let elapsed_seconds = elapsed.as_secs_f64();
    paint_loading_map(
        &painter,
        map_rect,
        elapsed_seconds,
        reduce_motion,
        dark_mode,
        palette,
    );

    let status_rect = Rect::from_min_max(
        pos2(viewport.left(), map_rect.bottom() + copy_gap),
        pos2(viewport.right(), viewport.bottom()),
    );
    let mut status_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("world_build_loading_status")
            .max_rect(status_rect)
            .layout(Layout::top_down(Align::Center)),
    );
    status_ui.spacing_mut().item_spacing.y = 0.0;

    paint_eyebrow_pill(&mut status_ui, elapsed_seconds, reduce_motion, palette);
    status_ui.add_space(EYEBROW_BOTTOM_GAP_POINTS);

    status_ui.label(
        RichText::new(if cancelling {
            cancelling_title()
        } else {
            active_title()
        })
        .size(title_size)
        .strong()
        .color(opaque(palette.ink)),
    );
    status_ui.add_space(TRACK_TOP_GAP_POINTS);

    paint_kinetic_track(&mut status_ui, elapsed_seconds, reduce_motion, palette);
    status_ui.add_space(CLOCK_TOP_GAP_POINTS);

    paint_elapsed_pill(&mut status_ui, elapsed, palette);
    status_ui.add_space(PROCESS_TOP_GAP_POINTS);

    status_ui.label(
        RichText::new(process_copy())
            .size(PROCESS_FONT_SIZE)
            .color(opaque(palette.muted)),
    );
    status_ui.add_space(CANCEL_TOP_GAP_POINTS);
    let cancel_resp = crate::ui::theme::secondary_button(
        &mut status_ui,
        !cancelling,
        cancel_button_label(cancelling),
    );
    !cancelling && (cancel_resp.clicked() || cancel_resp.is_pointer_button_down_on())
}

fn paint_eyebrow_pill(
    ui: &mut Ui,
    elapsed_seconds: f64,
    reduce_motion: bool,
    palette: &WorldLoadingPalette,
) {
    let pulse = if reduce_motion {
        1.0
    } else {
        let phase = (elapsed_seconds.rem_euclid(WORLD_LOADING_CYCLE_SECONDS)
            / WORLD_LOADING_CYCLE_SECONDS) as f32;
        0.55 + 0.45 * (phase * std::f32::consts::TAU).sin().mul_add(0.5, 0.5)
    };
    let text = RichText::new(eyebrow())
        .size(EYEBROW_FONT_SIZE)
        .strong()
        .color(opaque(palette.accent));
    let galley = WidgetText::from(text.clone()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Body,
    );
    let pad_x = 12.0_f32;
    let dot_diameter = 6.0_f32;
    let dot_gap = 7.0_f32;
    let pill_size = vec2(
        pad_x + dot_diameter + dot_gap + galley.size().x + pad_x,
        galley.size().y + 2.0 * EYEBROW_PILL_PAD_Y,
    );
    let (pill_rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());
    let painter = ui.painter();
    painter.rect(
        pill_rect,
        CornerRadius::same(255),
        opaque(palette.pill_bg),
        Stroke::new(1.0_f32, opaque(palette.pill_border)),
        StrokeKind::Inside,
    );
    let dot_center = pos2(
        pill_rect.left() + pad_x + dot_diameter * 0.5,
        pill_rect.center().y,
    );
    painter.circle_filled(
        dot_center,
        dot_diameter * 0.5,
        translucent(palette.accent, pulse),
    );
    let text_rect = Rect::from_min_max(
        pos2(
            pill_rect.left() + pad_x + dot_diameter + dot_gap,
            pill_rect.top(),
        ),
        pos2(pill_rect.right() - pad_x + 2.0, pill_rect.bottom()),
    );
    ui.put(text_rect, Label::new(text).selectable(false));
}

fn paint_kinetic_track(
    ui: &mut Ui,
    elapsed_seconds: f64,
    reduce_motion: bool,
    palette: &WorldLoadingPalette,
) {
    let width = TRACK_WIDTH_POINTS.min((ui.available_width() - 32.0).max(60.0));
    let (track_rect, _) = ui.allocate_exact_size(vec2(width, TRACK_HEIGHT_POINTS), Sense::hover());
    let rounding = CornerRadius::same(255);
    let painter = ui.painter();
    painter.rect_filled(track_rect, rounding, translucent(palette.outline, 0.22));

    let bar_width = width * TRACK_BAR_FRACTION;
    let bar_left = if reduce_motion {
        track_rect.center().x - bar_width * 0.5
    } else {
        let phase =
            elapsed_seconds.rem_euclid(WORLD_LOADING_CYCLE_SECONDS) / WORLD_LOADING_CYCLE_SECONDS;
        // Smooth ping-pong glide synced to the assembly/dissolve heartbeat.
        let travel = if phase < 0.5 {
            smoothstep(phase * 2.0)
        } else {
            1.0 - smoothstep((phase - 0.5) * 2.0)
        };
        track_rect.left() + travel * (width - bar_width)
    };
    let bar_rect = Rect::from_min_size(
        pos2(bar_left, track_rect.top()),
        vec2(bar_width, TRACK_HEIGHT_POINTS),
    );
    painter.rect_filled(bar_rect, rounding, translucent(palette.accent, 0.88));
}

fn paint_elapsed_pill(ui: &mut Ui, elapsed: Duration, palette: &WorldLoadingPalette) {
    let label = if crate::ui::i18n::is_english() {
        format!("{} · ELAPSED", format_elapsed(elapsed))
    } else {
        format!("已用时 · {}", format_elapsed(elapsed))
    };
    let text = RichText::new(label)
        .size(CLOCK_FONT_SIZE)
        .monospace()
        .color(opaque(palette.ink));
    let galley = WidgetText::from(text.clone()).into_galley(
        ui,
        Some(TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Monospace,
    );
    let pad_x = 14.0_f32;
    let pill_size = vec2(
        galley.size().x + 2.0 * pad_x,
        galley.size().y + 2.0 * CLOCK_PILL_PAD_Y,
    );
    let (pill_rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());
    ui.painter().rect(
        pill_rect,
        CornerRadius::same(255),
        opaque(palette.pill_bg),
        Stroke::new(1.0_f32, opaque(palette.pill_border)),
        StrokeKind::Inside,
    );
    ui.put(pill_rect, Label::new(text).selectable(false));
}

fn paint_loading_map(
    painter: &egui::Painter,
    map_rect: Rect,
    elapsed_seconds: f64,
    reduce_motion: bool,
    dark_mode: bool,
    palette: &WorldLoadingPalette,
) {
    let total_glow_alpha = if dark_mode {
        AMBIENT_TOTAL_ALPHA_DARK
    } else {
        AMBIENT_TOTAL_ALPHA_LIGHT
    };
    let bloom_radius = vec2(map_rect.width() * 0.44, map_rect.height() * 0.62);
    paint_soft_bloom(
        painter,
        map_rect.center() + vec2(-map_rect.width() * 0.14, -map_rect.height() * 0.08),
        bloom_radius,
        palette.accent,
        total_glow_alpha,
    );
    paint_soft_bloom(
        painter,
        map_rect.center() + vec2(map_rect.width() * 0.14, map_rect.height() * 0.10),
        bloom_radius,
        palette.glow_warm,
        total_glow_alpha * 0.9,
    );

    let geometry = projection_geometry();
    let screen_outline = to_screen_points(&geometry.outline, map_rect);
    let surface_alpha = if dark_mode {
        MAP_SURFACE_ALPHA_DARK
    } else {
        MAP_SURFACE_ALPHA_LIGHT
    };
    painter.add(Shape::convex_polygon(
        screen_outline.clone(),
        translucent(palette.surface, surface_alpha),
        Stroke::NONE,
    ));

    paint_graticule(
        painter,
        geometry,
        map_rect,
        palette.graticule,
        GRATICULE_UNDER_MINOR_ALPHA,
        GRATICULE_UNDER_MAJOR_ALPHA,
    );

    let loop_seconds = elapsed_seconds.rem_euclid(WORLD_LOADING_CYCLE_SECONDS);
    let wave_x = if reduce_motion {
        None
    } else {
        let wave_progress =
            smoothstep((loop_seconds - SHIMMER_START_SECONDS) / SHIMMER_DURATION_SECONDS);
        Some(-180.0 + wave_progress * (WORLD_LOADING_VIEWBOX_WIDTH + 360.0))
    };

    let frame = loading_frame(elapsed_seconds, reduce_motion);
    for (index, piece_frame) in frame.into_iter().enumerate() {
        if piece_frame.opacity <= f32::EPSILON {
            continue;
        }
        let points = clipped_piece_to_outline(
            index,
            piece_frame.travel,
            piece_frame.scale,
            &geometry.outline,
        );
        if points.len() < 3 {
            continue;
        }
        let piece = WORLD_LOADING_PIECES[index];
        let mut fill_rgb = palette.tones[piece.tone];
        if let Some(wave_front) = wave_x {
            let centroid = piece_centroid(piece.vertices);
            let distance =
                ((centroid[0] + centroid[1] * 0.35) - wave_front) / SHIMMER_BAND_WIDTH_VIEWBOX;
            let settled = 1.0 - piece_frame.travel.clamp(0.0, 1.0);
            let lift = (-distance * distance).exp() * SHIMMER_MAX_LIFT * settled;
            fill_rgb = lift_toward_white(fill_rgb, lift);
        }
        painter.add(Shape::convex_polygon(
            to_screen_points(&points, map_rect),
            translucent(fill_rgb, piece_frame.opacity),
            Stroke::new(
                MAP_PIECE_SEAM_WIDTH_POINTS,
                translucent(palette.seam, MAP_PIECE_SEAM_ALPHA * piece_frame.opacity),
            ),
        ));
    }

    paint_graticule(
        painter,
        geometry,
        map_rect,
        palette.graticule,
        GRATICULE_OVER_MINOR_ALPHA,
        GRATICULE_OVER_MAJOR_ALPHA,
    );

    painter.add(Shape::closed_line(
        screen_outline,
        Stroke::new(
            MAP_OUTLINE_WIDTH_POINTS,
            translucent(palette.outline, MAP_OUTLINE_ALPHA),
        ),
    ));
    painter.add(Shape::closed_line(
        to_screen_points(&geometry.outer_frame, map_rect),
        Stroke::new(
            OUTER_FRAME_WIDTH_POINTS,
            translucent(palette.outline, OUTER_FRAME_ALPHA),
        ),
    ));

    let tick_stroke = Stroke::new(1.1_f32, translucent(palette.outline, CARDINAL_TICK_ALPHA));
    for (start, end) in geometry.cardinal_ticks {
        painter.line_segment(
            [
                to_screen_point(start, map_rect),
                to_screen_point(end, map_rect),
            ],
            tick_stroke,
        );
    }
    let anchor_fill = translucent(palette.accent, 0.72);
    for anchor in geometry.equator_anchors {
        painter.circle_filled(
            to_screen_point(anchor, map_rect),
            CARDINAL_DOT_RADIUS_POINTS,
            anchor_fill,
        );
    }
}

fn paint_soft_bloom(
    painter: &egui::Painter,
    center: Pos2,
    max_radius: egui::Vec2,
    rgb: [u8; 3],
    total_alpha: f32,
) {
    let layer_alpha = total_alpha / AMBIENT_GLOW_LAYER_COUNT as f32;
    let fill = translucent(rgb, layer_alpha);
    for layer in 0..AMBIENT_GLOW_LAYER_COUNT {
        let t = (AMBIENT_GLOW_LAYER_COUNT - layer) as f32 / AMBIENT_GLOW_LAYER_COUNT as f32;
        // Quadratic spacing keeps radius density smoother near the bright core.
        let radius_scale = 0.24 + 0.76 * t * t;
        painter.add(Shape::ellipse_filled(
            center,
            max_radius * radius_scale,
            fill,
        ));
    }
}

fn paint_graticule(
    painter: &egui::Painter,
    geometry: &LoadingProjectionGeometry,
    map_rect: Rect,
    color: [u8; 3],
    minor_alpha: f32,
    major_alpha: f32,
) {
    let minor_stroke = Stroke::new(
        GRATICULE_MINOR_WIDTH_POINTS,
        translucent(color, minor_alpha),
    );
    let major_stroke = Stroke::new(
        GRATICULE_MAJOR_WIDTH_POINTS,
        translucent(color, major_alpha),
    );
    for (is_major, line) in geometry.parallels.iter().chain(geometry.meridians.iter()) {
        let stroke = if *is_major {
            major_stroke
        } else {
            minor_stroke
        };
        painter.add(Shape::line(to_screen_points(line, map_rect), stroke));
    }
}

fn loading_frame(
    elapsed_seconds: f64,
    reduce_motion: bool,
) -> [LoadingPieceFrame; WORLD_LOADING_PIECE_COUNT] {
    let loop_seconds = elapsed_seconds.rem_euclid(WORLD_LOADING_CYCLE_SECONDS);
    let stagger_seconds =
        WORLD_LOADING_STAGGER_WINDOW_SECONDS / (WORLD_LOADING_PIECE_COUNT - 1) as f64;
    std::array::from_fn(|index| {
        let delay = index as f64 * stagger_seconds;
        let enter = ease_out_cubic((loop_seconds - delay) / WORLD_LOADING_TRANSITION_SECONDS);
        let exit = smoothstep(
            (loop_seconds - WORLD_LOADING_EXIT_START_SECONDS - delay)
                / WORLD_LOADING_TRANSITION_SECONDS,
        );
        let travel = if reduce_motion {
            0.0
        } else {
            (1.0 - enter) + exit
        };
        let scale = if reduce_motion {
            1.0
        } else {
            1.0 - WORLD_LOADING_SCALE_INSET * travel.clamp(0.0, 1.0)
        };
        LoadingPieceFrame {
            opacity: enter * (1.0 - exit),
            travel,
            scale,
        }
    })
}

fn ease_out_cubic(value: f64) -> f32 {
    let t = value.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    (1.0 - inv * inv * inv) as f32
}

fn smoothstep(value: f64) -> f32 {
    let t = value.clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

fn projection_geometry() -> &'static LoadingProjectionGeometry {
    PROJECTION_GEOMETRY.get_or_init(build_projection_geometry)
}

fn build_projection_geometry() -> LoadingProjectionGeometry {
    let projection = SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.0)
        .expect("fixed Equal Earth projection must be valid");
    let bounds = projection.bounds();
    let projection_width = bounds.max_x() - bounds.min_x();
    let projection_height = bounds.max_y() - bounds.min_y();
    let projection_aspect = projection_width / projection_height;
    let viewbox_aspect = f64::from(WORLD_LOADING_VIEWBOX_WIDTH / WORLD_LOADING_VIEWBOX_HEIGHT);
    let projection_width_fraction =
        WORLD_LOADING_PROJECTION_HEIGHT_FRACTION * projection_aspect / viewbox_aspect;
    let center_x = (bounds.min_x() + bounds.max_x()) * 0.5;
    let center_y = (bounds.min_y() + bounds.max_y()) * 0.5;

    let project = |latitude: f64, longitude: f64| -> [f32; 2] {
        project_outline_point(
            projection,
            latitude,
            longitude,
            center_x,
            center_y,
            projection_width,
            projection_height,
            projection_width_fraction,
        )
    };

    let mut outline = Vec::with_capacity(2 * (WORLD_LOADING_OUTLINE_LATITUDE_STEPS + 1));
    for index in 0..=WORLD_LOADING_OUTLINE_LATITUDE_STEPS {
        let latitude = FRAC_PI_2 - PI * index as f64 / WORLD_LOADING_OUTLINE_LATITUDE_STEPS as f64;
        outline.push(project(latitude, PI));
    }
    for index in 0..=WORLD_LOADING_OUTLINE_LATITUDE_STEPS {
        let latitude = -FRAC_PI_2 + PI * index as f64 / WORLD_LOADING_OUTLINE_LATITUDE_STEPS as f64;
        outline.push(project(latitude, -PI));
    }

    let cx = WORLD_LOADING_VIEWBOX_WIDTH * 0.5;
    let cy = WORLD_LOADING_VIEWBOX_HEIGHT * 0.5;
    let outer_frame: Vec<[f32; 2]> = outline
        .iter()
        .map(|&[x, y]| {
            [
                cx + (x - cx) * OUTER_FRAME_SCALE_X,
                cy + (y - cy) * OUTER_FRAME_SCALE_Y,
            ]
        })
        .collect();

    let parallels = GRATICULE_PARALLELS_DEG
        .iter()
        .map(|&lat_deg| {
            let lat = lat_deg.to_radians();
            let points = (0..=GRATICULE_SAMPLE_STEPS)
                .map(|step| {
                    let lon = -PI + 2.0 * PI * step as f64 / GRATICULE_SAMPLE_STEPS as f64;
                    project(lat, lon)
                })
                .collect();
            (lat_deg == 0.0, points)
        })
        .collect();

    let meridians = GRATICULE_MERIDIANS_DEG
        .iter()
        .map(|&lon_deg| {
            let lon = lon_deg.to_radians();
            let points = (0..=GRATICULE_SAMPLE_STEPS)
                .map(|step| {
                    let lat = -FRAC_PI_2 + PI * step as f64 / GRATICULE_SAMPLE_STEPS as f64;
                    project(lat, lon)
                })
                .collect();
            (lon_deg == 0.0, points)
        })
        .collect();

    let north = project(FRAC_PI_2, 0.0);
    let south = project(-FRAC_PI_2, 0.0);
    let west = project(0.0, -PI);
    let east = project(0.0, PI);
    let north_outer = [cx, cy + (north[1] - cy) * OUTER_FRAME_SCALE_Y];
    let south_outer = [cx, cy + (south[1] - cy) * OUTER_FRAME_SCALE_Y];
    let west_outer = [cx + (west[0] - cx) * OUTER_FRAME_SCALE_X, cy];
    let east_outer = [cx + (east[0] - cx) * OUTER_FRAME_SCALE_X, cy];

    let cardinal_ticks = [
        (
            north_outer,
            [north_outer[0], north_outer[1] - CARDINAL_TICK_VIEWBOX_UNITS],
        ),
        (
            south_outer,
            [south_outer[0], south_outer[1] + CARDINAL_TICK_VIEWBOX_UNITS],
        ),
        (
            west_outer,
            [west_outer[0] - CARDINAL_TICK_VIEWBOX_UNITS, west_outer[1]],
        ),
        (
            east_outer,
            [east_outer[0] + CARDINAL_TICK_VIEWBOX_UNITS, east_outer[1]],
        ),
    ];
    let equator_anchors = [west_outer, east_outer];

    LoadingProjectionGeometry {
        outline,
        outer_frame,
        parallels,
        meridians,
        cardinal_ticks,
        equator_anchors,
    }
}

#[allow(clippy::too_many_arguments)]
fn project_outline_point(
    projection: SphericalProjection,
    latitude: f64,
    longitude: f64,
    center_x: f64,
    center_y: f64,
    projection_width: f64,
    projection_height: f64,
    projection_width_fraction: f64,
) -> [f32; 2] {
    let point = projection
        .forward_latitude_relative_longitude(latitude, longitude)
        .expect("fixed outline samples must lie inside Equal Earth");
    [
        ((0.5 + (point.x() - center_x) / projection_width * projection_width_fraction)
            * f64::from(WORLD_LOADING_VIEWBOX_WIDTH)) as f32,
        ((0.5
            - (point.y() - center_y) / projection_height
                * WORLD_LOADING_PROJECTION_HEIGHT_FRACTION)
            * f64::from(WORLD_LOADING_VIEWBOX_HEIGHT)) as f32,
    ]
}

fn piece_centroid(vertices: &[usize]) -> [f32; 2] {
    let (sum_x, sum_y) = vertices.iter().fold((0.0_f32, 0.0_f32), |sum, &index| {
        let point = WORLD_LOADING_VERTICES[index];
        (sum.0 + point[0], sum.1 + point[1])
    });
    let count = vertices.len() as f32;
    [sum_x / count, sum_y / count]
}

fn clipped_piece_to_outline(
    piece_index: usize,
    travel: f32,
    scale: f32,
    outline: &[[f32; 2]],
) -> Vec<[f32; 2]> {
    let piece = WORLD_LOADING_PIECES[piece_index];
    let centroid = piece_centroid(piece.vertices);
    let direction_x = centroid[0] - WORLD_LOADING_VIEWBOX_WIDTH * 0.5;
    let direction_y = centroid[1] - WORLD_LOADING_VIEWBOX_HEIGHT * 0.5;
    let direction_length = direction_x.hypot(direction_y);
    let offset = WORLD_LOADING_TRAVEL_VIEWBOX_UNITS * travel;
    let translation = if direction_length > f32::EPSILON {
        [
            direction_x / direction_length * offset,
            direction_y / direction_length * offset,
        ]
    } else {
        [0.0, 0.0]
    };
    let transformed: Vec<_> = piece
        .vertices
        .iter()
        .map(|&index| {
            let point = WORLD_LOADING_VERTICES[index];
            [
                centroid[0] + (point[0] - centroid[0]) * scale + translation[0],
                centroid[1] + (point[1] - centroid[1]) * scale + translation[1],
            ]
        })
        .collect();
    let clipped = clip_convex_polygon(&transformed, outline);
    debug_assert!(clipped
        .iter()
        .all(|&point| point_is_inside_convex_polygon(point, outline)));
    clipped
}

fn clip_convex_polygon(subject: &[[f32; 2]], clip_window: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let orientation = polygon_area(clip_window).signum();
    let mut output = subject.to_vec();
    for edge_index in 0..clip_window.len() {
        if output.is_empty() {
            break;
        }
        let clip_start = clip_window[edge_index];
        let clip_end = clip_window[(edge_index + 1) % clip_window.len()];
        let input = std::mem::take(&mut output);
        let mut previous = *input.last().expect("non-empty polygon");
        let mut previous_inside = point_is_inside_edge(previous, clip_start, clip_end, orientation);
        for current in input {
            let current_inside = point_is_inside_edge(current, clip_start, clip_end, orientation);
            if current_inside {
                if !previous_inside {
                    output.push(segment_edge_intersection(
                        previous, current, clip_start, clip_end,
                    ));
                }
                output.push(current);
            } else if previous_inside {
                output.push(segment_edge_intersection(
                    previous, current, clip_start, clip_end,
                ));
            }
            previous = current;
            previous_inside = current_inside;
        }
    }
    output
}

fn point_is_inside_convex_polygon(point: [f32; 2], polygon: &[[f32; 2]]) -> bool {
    let orientation = polygon_area(polygon).signum();
    (0..polygon.len()).all(|index| {
        point_is_inside_edge(
            point,
            polygon[index],
            polygon[(index + 1) % polygon.len()],
            orientation,
        )
    })
}

fn point_is_inside_edge(
    point: [f32; 2],
    edge_start: [f32; 2],
    edge_end: [f32; 2],
    orientation: f32,
) -> bool {
    cross(
        [edge_end[0] - edge_start[0], edge_end[1] - edge_start[1]],
        [point[0] - edge_start[0], point[1] - edge_start[1]],
    ) * orientation
        >= -CLIP_CROSS_EPSILON
}

fn segment_edge_intersection(
    segment_start: [f32; 2],
    segment_end: [f32; 2],
    edge_start: [f32; 2],
    edge_end: [f32; 2],
) -> [f32; 2] {
    let edge = [edge_end[0] - edge_start[0], edge_end[1] - edge_start[1]];
    let start_distance = cross(
        edge,
        [
            segment_start[0] - edge_start[0],
            segment_start[1] - edge_start[1],
        ],
    );
    let end_distance = cross(
        edge,
        [
            segment_end[0] - edge_start[0],
            segment_end[1] - edge_start[1],
        ],
    );
    let amount = start_distance / (start_distance - end_distance);
    [
        segment_start[0] + (segment_end[0] - segment_start[0]) * amount,
        segment_start[1] + (segment_end[1] - segment_start[1]) * amount,
    ]
}

fn cross(left: [f32; 2], right: [f32; 2]) -> f32 {
    left[0] * right[1] - left[1] * right[0]
}

fn polygon_area(points: &[[f32; 2]]) -> f32 {
    points
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let next = points[(index + 1) % points.len()];
            point[0] * next[1] - next[0] * point[1]
        })
        .sum::<f32>()
        * 0.5
}

fn to_screen_point(point: [f32; 2], map_rect: Rect) -> Pos2 {
    pos2(
        map_rect.left() + point[0] / WORLD_LOADING_VIEWBOX_WIDTH * map_rect.width(),
        map_rect.top() + point[1] / WORLD_LOADING_VIEWBOX_HEIGHT * map_rect.height(),
    )
}

fn to_screen_points(points: &[[f32; 2]], map_rect: Rect) -> Vec<Pos2> {
    points
        .iter()
        .map(|&point| to_screen_point(point, map_rect))
        .collect()
}

fn lift_toward_white(rgb: [u8; 3], amount: f32) -> [u8; 3] {
    let t = amount.clamp(0.0, 1.0);
    let lift = |channel: u8| -> u8 {
        (f32::from(channel) + (255.0 - f32::from(channel)) * t).round() as u8
    };
    [lift(rgb[0]), lift(rgb[1]), lift(rgb[2])]
}

fn format_elapsed(elapsed: Duration) -> String {
    let whole_seconds = elapsed.as_secs();
    format!("{:02}:{:02}", whole_seconds / 60, whole_seconds % 60)
}

fn opaque(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

fn translucent(rgb: [u8; 3], alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        rgb[0],
        rgb[1],
        rgb[2],
        (alpha.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use super::*;

    const EPSILON: f32 = 1.0e-4;

    #[test]
    fn puzzle_is_twenty_convex_shared_edge_pieces_with_safe_tones() {
        assert_eq!(WORLD_LOADING_PIECES.len(), 20);

        let mut used_tones = BTreeSet::new();
        for piece in WORLD_LOADING_PIECES {
            assert!(piece.vertices.len() >= 3);
            assert!(piece
                .vertices
                .iter()
                .all(|&index| index < WORLD_LOADING_VERTICES.len()));
            assert!(is_convex(piece.vertices));
            used_tones.insert(piece.tone);
        }
        assert_eq!(used_tones.len(), WORLD_LOADING_PALETTE_LIGHT.tones.len());
        assert_eq!(used_tones.len(), WORLD_LOADING_PALETTE_DARK.tones.len());

        for (left, left_piece) in WORLD_LOADING_PIECES.iter().enumerate() {
            for (right, right_piece) in WORLD_LOADING_PIECES.iter().enumerate().skip(left + 1) {
                if pieces_share_edge(left_piece.vertices, right_piece.vertices) {
                    assert_ne!(
                        left_piece.tone, right_piece.tone,
                        "adjacent pieces {left} and {right} share a tone"
                    );
                }
            }
        }
    }

    #[test]
    fn canonical_equal_earth_outline_has_expected_projection_proportions() {
        let outline = &projection_geometry().outline;
        let min_x = outline
            .iter()
            .map(|point| point[0])
            .fold(f32::INFINITY, f32::min);
        let max_x = outline
            .iter()
            .map(|point| point[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = outline
            .iter()
            .map(|point| point[1])
            .fold(f32::INFINITY, f32::min);
        let max_y = outline
            .iter()
            .map(|point| point[1])
            .fold(f32::NEG_INFINITY, f32::max);

        assert!((min_y - 0.1 * WORLD_LOADING_VIEWBOX_HEIGHT).abs() < EPSILON);
        assert!((max_y - 0.9 * WORLD_LOADING_VIEWBOX_HEIGHT).abs() < EPSILON);
        let aspect = (max_x - min_x) / (max_y - min_y);
        assert!((2.04..2.07).contains(&aspect));

        let polar_width = outline[outline.len() - 1][0] - outline[0][0];
        let equatorial_width = max_x - min_x;
        assert!((0.59..0.595).contains(&(polar_width.abs() / equatorial_width)));
    }

    #[test]
    fn graticule_samples_lie_inside_equal_earth_outline() {
        let geometry = projection_geometry();
        assert_eq!(geometry.parallels.len(), GRATICULE_PARALLELS_DEG.len());
        assert_eq!(geometry.meridians.len(), GRATICULE_MERIDIANS_DEG.len());
        for (_, line) in geometry.parallels.iter().chain(geometry.meridians.iter()) {
            assert_eq!(line.len(), GRATICULE_SAMPLE_STEPS + 1);
            assert!(line
                .iter()
                .all(|&point| point_is_inside_convex_polygon(point, &geometry.outline)));
        }
    }

    #[test]
    fn resting_pieces_clip_to_exactly_one_projection_surface() {
        let outline = &projection_geometry().outline;
        let pieces_area: f32 = (0..WORLD_LOADING_PIECES.len())
            .map(|index| polygon_area(&clipped_piece_to_outline(index, 0.0, 1.0, outline)).abs())
            .sum();
        let outline_area = polygon_area(outline).abs();
        let accumulated_area_tolerance =
            outline_area * f32::EPSILON * WORLD_LOADING_PIECE_COUNT as f32;

        assert!(
            (pieces_area - outline_area).abs() <= accumulated_area_tolerance,
            "pieces {pieces_area}, outline {outline_area}, delta {}",
            pieces_area - outline_area
        );
        for index in 0..WORLD_LOADING_PIECES.len() {
            let clipped =
                clipped_piece_to_outline(index, 1.0, 1.0 - WORLD_LOADING_SCALE_INSET, outline);
            assert!(!clipped.is_empty());
            assert!(clipped
                .iter()
                .all(|point| point_is_inside_convex_polygon(*point, outline)));
        }
    }

    #[test]
    fn pieces_enter_and_exit_in_order_with_outward_motion() {
        let entering = loading_frame(0.25, false);
        assert!(entering[0].opacity > entering[1].opacity);
        assert!(entering[1].opacity > entering[2].opacity);
        assert!(entering[0].travel < entering[1].travel);
        assert!(entering[1].travel < entering[2].travel);
        assert!(entering[0].scale > entering[1].scale);
        assert!(entering[1].scale > entering[2].scale);

        let holding = loading_frame(1.40, false);
        for piece in holding {
            assert_eq!(piece.opacity, 1.0);
            assert_eq!(piece.travel, 0.0);
            assert_eq!(piece.scale, 1.0);
        }

        let exiting = loading_frame(WORLD_LOADING_EXIT_START_SECONDS + 0.18, false);
        assert!((exiting[0].opacity - 0.5).abs() < EPSILON);
        assert!(exiting[1].opacity > exiting[0].opacity);
        assert!(exiting[2].opacity > exiting[1].opacity);
        assert!(exiting[2].opacity < 1.0);
        assert_eq!(exiting[8].opacity, 1.0);
        assert!(exiting[0].travel > exiting[1].travel);
        assert!(exiting[1].travel > exiting[2].travel);
        assert_eq!(exiting[8].travel, 0.0);
        assert_eq!(exiting[8].scale, 1.0);
    }

    #[test]
    fn choreography_loops_without_drift_and_reduced_motion_only_removes_travel() {
        let first = loading_frame(0.25, false);
        assert_eq!(
            first,
            loading_frame(0.25 + WORLD_LOADING_CYCLE_SECONDS, false)
        );

        let reduced = loading_frame(0.25, true);
        for (full, reduced) in first.into_iter().zip(reduced) {
            assert_eq!(full.opacity, reduced.opacity);
            assert_eq!(reduced.travel, 0.0);
            assert_eq!(reduced.scale, 1.0);
        }
    }

    #[test]
    fn elapsed_clock_is_stable_beyond_one_hour() {
        assert_eq!(format_elapsed(Duration::ZERO), "00:00");
        assert_eq!(format_elapsed(Duration::from_millis(65_900)), "01:05");
        assert_eq!(format_elapsed(Duration::from_secs(3_600)), "60:00");
    }

    struct LanguageGuard {
        previous: crate::ui::i18n::UiLanguage,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl LanguageGuard {
        fn set(lang: crate::ui::i18n::UiLanguage) -> Self {
            let lock = crate::ui::spherical::attribution_badge_tests::UI_LANGUAGE_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = crate::ui::i18n::current_language();
            crate::ui::i18n::set_language(lang);
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for LanguageGuard {
        fn drop(&mut self) {
            crate::ui::i18n::set_language(self.previous);
        }
    }

    #[test]
    fn loading_view_draws_bilingual_status_text_and_pieces_in_light_and_dark() {
        use crate::ui::i18n::UiLanguage;

        for (lang, expected_eyebrow, expected_elapsed, expected_cancel) in [
            (
                UiLanguage::ZhCn,
                "世界生成引擎",
                "已用时 · 00:01",
                "取消生成",
            ),
            (
                UiLanguage::EnUs,
                "WORLD FORMATION ENGINE",
                "00:01 · ELAPSED",
                "Cancel Build",
            ),
        ] {
            let _guard = LanguageGuard::set(lang);
            for dark_mode in [false, true] {
                let context = egui::Context::default();
                context.set_visuals(if dark_mode {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut cancel_requested = true;
                let output = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(960.0, 640.0),
                        )),
                        ..Default::default()
                    },
                    |context| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(
                            context,
                            |ui| {
                                cancel_requested = show_world_loading(
                                    ui,
                                    Duration::from_millis(1_300),
                                    false,
                                    false,
                                );
                            },
                        );
                    },
                );
                assert!(!cancel_requested);

                let mut texts = Vec::new();
                let mut filled_paths = 0;
                for shape in &output.shapes {
                    collect_rendered_content(&shape.shape, &mut texts, &mut filled_paths);
                }
                assert!(texts.iter().any(|text| text == active_title()));
                assert!(texts.iter().any(|text| text == expected_eyebrow));
                assert!(texts.iter().any(|text| text == expected_elapsed));
                assert!(texts.iter().any(|text| text == process_copy()));
                assert!(texts.iter().any(|text| text == expected_cancel));
                assert!(filled_paths > WORLD_LOADING_PIECE_COUNT);
            }
        }
    }

    #[test]
    fn cancel_button_fires_on_pointer_down_and_is_suppressed_while_cancelling() {
        let _guard = LanguageGuard::set(crate::ui::i18n::UiLanguage::ZhCn);
        let context = egui::Context::default();
        crate::ui::theme::install_studio_theme(&context);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0));

        // 1. Idle pass locates the cancel button and confirms it is not clipped on 640 px height.
        let initial = context.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        assert!(!show_world_loading(
                            ui,
                            Duration::from_secs(2),
                            false,
                            false,
                        ));
                    });
            },
        );
        let cancel_rect = find_text_rect(&initial.shapes, "取消生成").expect("cancel CTA text");
        assert!(
            cancel_rect.bottom() <= screen.bottom(),
            "cancel CTA clipped below 640 px viewport: {cancel_rect:?}"
        );
        let cancel_pos = cancel_rect.center();

        // 2. Pointer-down on the active cancel button immediately returns true.
        let mut fired_on_down = false;
        let _ = context.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(cancel_pos),
                    egui::Event::PointerButton {
                        pos: cancel_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        fired_on_down =
                            show_world_loading(ui, Duration::from_secs(2), false, false);
                    });
            },
        );
        assert!(
            fired_on_down,
            "pointer-down on Cancel Build must immediately return true"
        );

        // 3. When cancelling == true, pointer-down returns false and shows cancelling label.
        let mut fired_while_cancelling = true;
        let cancelling_out = context.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(cancel_pos),
                    egui::Event::PointerButton {
                        pos: cancel_pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        fired_while_cancelling =
                            show_world_loading(ui, Duration::from_secs(2), false, true);
                    });
            },
        );
        assert!(
            !fired_while_cancelling,
            "Cancel Build must return false when cancelling is already true"
        );
        assert!(find_text_rect(&cancelling_out.shapes, "正在取消…").is_some());
    }

    fn is_convex(indices: &[usize]) -> bool {
        let mut direction = 0.0_f32;
        for index in 0..indices.len() {
            let a = WORLD_LOADING_VERTICES[indices[index]];
            let b = WORLD_LOADING_VERTICES[indices[(index + 1) % indices.len()]];
            let c = WORLD_LOADING_VERTICES[indices[(index + 2) % indices.len()]];
            let turn = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
            if turn.abs() <= f32::EPSILON {
                continue;
            }
            if direction != 0.0 && turn.signum() != direction {
                return false;
            }
            direction = turn.signum();
        }
        direction != 0.0
    }

    fn pieces_share_edge(left: &[usize], right: &[usize]) -> bool {
        (0..left.len()).any(|left_index| {
            let edge = [left[left_index], left[(left_index + 1) % left.len()]];
            (0..right.len()).any(|right_index| {
                let candidate = [right[right_index], right[(right_index + 1) % right.len()]];
                edge == [candidate[1], candidate[0]]
            })
        })
    }

    fn collect_rendered_content(
        shape: &egui::epaint::Shape,
        texts: &mut Vec<String>,
        filled_paths: &mut usize,
    ) {
        match shape {
            egui::epaint::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
            egui::epaint::Shape::Path(path) if path.fill != Color32::TRANSPARENT => {
                *filled_paths += 1;
            }
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_rendered_content(shape, texts, filled_paths);
                }
            }
            _ => {}
        }
    }

    fn find_text_rect(shapes: &[egui::epaint::ClippedShape], target: &str) -> Option<Rect> {
        for clipped in shapes {
            if let Some(rect) = find_text_rect_in_shape(&clipped.shape, target) {
                return Some(rect);
            }
        }
        None
    }

    fn find_text_rect_in_shape(shape: &egui::epaint::Shape, target: &str) -> Option<Rect> {
        match shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == target => {
                Some(text.visual_bounding_rect())
            }
            egui::epaint::Shape::Vec(nested) => nested
                .iter()
                .find_map(|child| find_text_rect_in_shape(child, target)),
            _ => None,
        }
    }
}
