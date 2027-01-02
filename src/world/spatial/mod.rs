//! Immutable planar and spherical cells, edges, topology queries, and validation.

mod audited_platform;
mod boundary_distance;
mod natural_surface;
mod remap;
mod snapshot;
mod sphere_geometry;
mod spherical_snapshot;
mod spherical_validation;
mod surface_ref;
mod topology;
mod validation;

pub use audited_platform::{
    audited_float_platform, float_platform_canary, AUDITED_FLOAT_PLATFORM_CANARY,
};
pub use boundary_distance::{boundary_distance_m, nearest_label};
pub use natural_surface::{
    NaturalSurface, NaturalSurfaceError, PlanarNaturalSurface, SphericalNaturalSurface,
    SphericalSurfaceCellFrame, SphericalSurfaceEdgeFrame, SurfaceCellMetrics, SurfaceEdgeMetrics,
};
pub use remap::{
    ConservativeSurfaceMap, ConservativeSurfaceMapError, RemapSolveStats, SurfaceOverlapWeight,
    TangentTransform, CONSERVATIVE_SURFACE_MAP_SCHEMA_V1,
};
pub use snapshot::{SpatialCell, SpatialEdge, SpatialSnapshot, SPATIAL_SCHEMA_V1};
pub(crate) use sphere_geometry::{
    add, central_angle_raw, cross, dot, normalize_legacy_compatible, oriented_arc_normal,
    project_tangent_raw, scale, spherical_triangle_area_unit_raw, subtract,
};
pub use sphere_geometry::{
    canonical_east_north_basis, central_angle, geometric_midpoint, gnomonic_forward,
    gnomonic_inverse, latitude_longitude_radians, project_tangent, spherical_triangle_area_unit,
    SphereGeometryError, UnitVector3,
};
pub use spherical_snapshot::{
    SphericalSurfaceCell, SphericalSurfaceEdge, SphericalSurfaceSnapshot, SphericalSurfaceVertex,
    SPHERICAL_SURFACE_SCHEMA_V1, SPHERICAL_SURFACE_SCHEMA_V2, SPHERICAL_SURFACE_SCHEMA_V3,
};
pub(crate) use spherical_validation::spherical_polygon_metrics;
pub use spherical_validation::SphericalSurfaceValidationError;
pub use surface_ref::{SurfaceGeometryKind, SurfaceRef, SurfaceRefError};
pub use topology::Topology;
pub use validation::SpatialValidationError;
