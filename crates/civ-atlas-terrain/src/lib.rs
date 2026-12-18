//! Terrain generation ported from Civ Atlas; see NOTICE.md for source and licenses.
/// Pinned upstream source revision; it is part of the terrain source identity.
pub const UPSTREAM_REVISION: &str = "176cc9168a69be30d1e09bfd85db84a5f3fb99da";
/// Package version declared in the pinned Civ Atlas package.json.
pub const UPSTREAM_PACKAGE_VERSION: &str = "1.5.0";
/// Source GENERATOR_VERSION from the pinned src/gen/edits.ts.
pub const UPSTREAM_GENERATOR_VERSION: u32 = 57;

mod creeks;
mod edits;
mod erosion;
mod estuary;
mod fine;
mod gully;
mod initial_sea_ice;
mod raster;
mod river_geometry;
mod shoreline;
mod valleys;
pub use fine::{
    FineScale, FineSurfaceSampler, FineTerrain, LakePrior, LocatedSurfaceSample, SurfaceSample,
    FINE_TERRAIN_VERSION,
};
#[cfg(test)]
#[allow(dead_code)]
mod fine_reference {
    include!("../reference/fine.rs");
}
mod initial_climate;
mod initial_currents;
mod inland_sea;
mod params;
mod tectonics;
mod util;
pub use edits::{
    preview_edits_on_surface, BrushFalloff, ImportedMaskMode, ImportedTerrainMask,
    TerrainAuthorEdits, TerrainBrushOp, TerrainBrushStroke, TerrainEditPreview, TerrainEditStage,
    BRUSH_RADIUS_RAD_RANGE, BRUSH_STRENGTH_RANGE, FLATTEN_TARGET_ELEVATION_M_RANGE,
    IMPORTED_MASK_HEIGHT_RANGE, IMPORTED_MASK_HEIGHT_SCALE_M_RANGE,
    IMPORTED_MASK_LON_OFFSET_DEG_RANGE, IMPORTED_MASK_THRESHOLD_RANGE, IMPORTED_MASK_WIDTH_RANGE,
    MAX_AUTHORED_LAND_FRACTION, MAX_IMPORTED_MASK_B64_BYTES, MAX_POINTS_PER_STROKE,
    MAX_TERRAIN_EDIT_STROKES, MAX_TOTAL_STROKE_POINTS, MIN_AUTHORED_LAND_FRACTION,
};
pub use params::{LandmassStyle, TerrainParams, TerrainShape};
mod terrain;
pub use terrain::{generate_terrain, generate_terrain_with_edits, Terrain};
#[cfg(test)]
#[allow(dead_code)]
mod terrain_reference {
    include!("../reference/terrain.rs");
}
pub(crate) mod mesh;
pub(crate) mod noise;
pub(crate) mod random;
/// Invalid parameters or interruption while building terrain.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum TerrainError {
    /// Surface sampling requires a finite, nonzero direction vector.
    #[error("invalid surface direction")]
    InvalidDirection,
    /// A named author control is outside the supported source UI domain.
    #[error("invalid terrain parameter: {name}")]
    InvalidParameter {
        /// Name of the rejected control.
        name: &'static str,
    },
    /// The requested mesh exceeds the supported domain.
    #[error("invalid mesh dimensions or spacing")]
    InvalidMesh,
    /// The caller requested cancellation.
    #[error("terrain generation cancelled")]
    Cancelled,
    /// A generated field was non-finite or inconsistent with its mesh.
    #[error("invalid generated terrain field: {field}")]
    InvalidOutput {
        /// Name of the invalid field.
        field: &'static str,
    },
    /// Authored terrain edits pushed realized land fraction outside the supported physical domain.
    #[error(
        "authored land fraction {:.1}% is outside the supported range {:.0}%..={:.0}%",
        land_fraction * 100.0,
        min_fraction * 100.0,
        max_fraction * 100.0
    )]
    AuthoredLandFractionOutOfBounds {
        /// Realized land fraction after applying authored terrain edits.
        land_fraction: f64,
        /// Minimum physically supported land fraction.
        min_fraction: f64,
        /// Maximum physically supported land fraction.
        max_fraction: f64,
    },
}
#[cfg(test)]
mod tests;

mod triangulation;

pub(crate) mod geometry;

#[cfg(test)]
mod geometry_reference {
    include!("../reference/geometry.rs");
    pub(crate) fn trig_matches() -> bool {
        TRIG.iter().all(|&(x, expected)| {
            let x = std::hint::black_box(x);
            [x.sin(), x.cos(), x.asin(), x.atan2(-0.3)]
                .map(crate::random::round24)
                .map(f64::to_bits)
                == expected
        })
    }
}
