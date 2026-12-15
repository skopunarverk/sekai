//! Voronoi surface topology, finite-volume differential operators, and
//! 2-level Galerkin-preconditioned Krylov linear solvers (real and complex).

use super::super::{check_cancelled, AtlasGenerationError};
use crate::engine::BuildCancellation;
use crate::world::natural::{
    DIAGNOSTIC_COARSE_V_CYCLE_MAX_ITERATIONS, DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE,
    DIAGNOSTIC_LINEAR_MAX_ITERATIONS, DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE,
};
use crate::world::spatial::{canonical_east_north_basis, cross, dot, SphericalSurfaceSnapshot};

/// Convergence telemetry returned by a linear solve.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LinearSolveStats {
    pub(super) iterations: u64,
    pub(super) initial_residual: f64,
    pub(super) final_residual: f64,
}

impl LinearSolveStats {
    pub(super) fn merge(&mut self, other: Self) {
        self.iterations = self.iterations.saturating_add(other.iterations);
        self.initial_residual = self.initial_residual.max(other.initial_residual);
        self.final_residual = self.final_residual.max(other.final_residual);
    }
}

/// Complex number in `f64` for harmonic EBM solves (avoids adding an external crate).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct C64 {
    pub(super) re: f64,
    pub(super) im: f64,
}

impl C64 {
    pub(super) const ZERO: Self = Self { re: 0.0, im: 0.0 };
    pub(super) const ONE: Self = Self { re: 1.0, im: 0.0 };

    #[inline]
    pub(super) const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    #[inline]
    pub(super) const fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }

    #[inline]
    pub(super) const fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }

    #[inline]
    pub(super) const fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    pub(super) const fn scale(self, s: f64) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }

    #[inline]
    pub(super) const fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    #[inline]
    pub(super) const fn norm_sq(self) -> f64 {
        self.re * self.re + self.im * self.im
    }

    #[inline]
    pub(super) fn div(self, rhs: Self) -> Self {
        let denom = rhs.norm_sq();
        if denom == 0.0 {
            Self::ZERO
        } else {
            Self {
                re: (self.re * rhs.re + self.im * rhs.im) / denom,
                im: (self.im * rhs.re - self.re * rhs.im) / denom,
            }
        }
    }
}

/// Sparse real matrix on the Voronoi adjacency graph:
/// `(A x)_i = diag[i] * x[i] + sum_{k in offsets[i]..offsets[i+1]} off[k] * x[neighbors[k].0]`.
pub(super) struct RealGraphMatrix {
    pub(super) diag: Vec<f64>,
    pub(super) off: Vec<f64>,
}

/// Sparse complex matrix on the Voronoi adjacency graph with complex diagonal
/// and real off-diagonal entries (exact form of periodic Fourier EBM `B + i*w*C + L`).
pub(super) struct ComplexGraphMatrix {
    pub(super) diag: Vec<C64>,
    pub(super) off: Vec<f64>,
}

/// Sentinel in `CoarseGraph::fine_edge_to_coarse` for an inactive fine edge.
const COARSE_SLOT_INACTIVE: u32 = u32::MAX;
/// Sentinel in `CoarseGraph::fine_edge_to_coarse` for an edge inside one coarse aggregate (`cj == ci`).
const COARSE_SLOT_DIAG: u32 = u32::MAX - 1;

/// Unstructured greedy 2-hop aggregation for Galerkin 2-level V-cycle preconditioning.
pub(super) struct CoarseGraph {
    pub(super) coarse_count: usize,
    /// `u32::MAX` denotes an inactive (Dirichlet-excluded) fine cell.
    pub(super) cell_to_coarse: Vec<u32>,
    pub(super) coarse_offsets: Vec<usize>,
    pub(super) coarse_neighbors: Vec<u32>,
    /// Exclusive end index of the strictly lower-triangular prefix (`cj < ci`) per coarse row.
    coarse_lower_end: Vec<usize>,
    /// Direct map from fine CSR edge index `k` to `coarse_mat.off` index (or `COARSE_SLOT_DIAG`/`COARSE_SLOT_INACTIVE`).
    fine_edge_to_coarse: Vec<u32>,
}

/// Reusable workspace for real BiCGSTAB + 2-level Galerkin V-cycle across Newton passes.
pub(super) struct RealBicgstabScratch {
    inv_diag: Vec<f64>,
    ax: Vec<f64>,
    r: Vec<f64>,
    r_hat: Vec<f64>,
    p: Vec<f64>,
    v: Vec<f64>,
    s: Vec<f64>,
    t: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
    coarse_diag: Vec<f64>,
    coarse_off_diag: Vec<f64>,
    coarse_inv_diag: Vec<f64>,
    coarse_off: Vec<f64>,
    coarse_off_cached: bool,
    rc: Vec<f64>,
    c_x: Vec<f64>,
    c_r: Vec<f64>,
    c_r_hat: Vec<f64>,
    c_p: Vec<f64>,
    c_v: Vec<f64>,
    c_s: Vec<f64>,
    c_t: Vec<f64>,
    c_y: Vec<f64>,
    c_z: Vec<f64>,
}

impl RealBicgstabScratch {
    pub(super) fn new(n: usize, coarse: &CoarseGraph) -> Self {
        let nc = coarse.coarse_count;
        Self {
            inv_diag: vec![0.0; n],
            ax: vec![0.0; n],
            r: vec![0.0; n],
            r_hat: vec![0.0; n],
            p: vec![0.0; n],
            v: vec![0.0; n],
            s: vec![0.0; n],
            t: vec![0.0; n],
            y: vec![0.0; n],
            z: vec![0.0; n],
            coarse_diag: vec![0.0; nc],
            coarse_off_diag: vec![0.0; nc],
            coarse_inv_diag: vec![0.0; nc],
            coarse_off: vec![0.0; coarse.coarse_neighbors.len()],
            coarse_off_cached: false,
            rc: vec![0.0; nc],
            c_x: vec![0.0; nc],
            c_r: vec![0.0; nc],
            c_r_hat: vec![0.0; nc],
            c_p: vec![0.0; nc],
            c_v: vec![0.0; nc],
            c_s: vec![0.0; nc],
            c_t: vec![0.0; nc],
            c_y: vec![0.0; nc],
            c_z: vec![0.0; nc],
        }
    }
}

struct ComplexCoarseScratch {
    fine_inv_diag: Vec<C64>,
    coarse_inv_diag: Vec<C64>,
    rc: Vec<C64>,
    x: Vec<C64>,
    r: Vec<C64>,
    r_hat: Vec<C64>,
    p: Vec<C64>,
    v: Vec<C64>,
    s: Vec<C64>,
    t: Vec<C64>,
    y: Vec<C64>,
    z: Vec<C64>,
}

impl ComplexCoarseScratch {
    fn new(fine_diag: &[C64], coarse_diag: &[C64]) -> Self {
        let nc = coarse_diag.len();
        Self {
            fine_inv_diag: fine_diag.iter().map(|&d| C64::ONE.div(d)).collect(),
            coarse_inv_diag: coarse_diag.iter().map(|&d| C64::ONE.div(d)).collect(),
            rc: vec![C64::ZERO; nc],
            x: vec![C64::ZERO; nc],
            r: vec![C64::ZERO; nc],
            r_hat: vec![C64::ZERO; nc],
            p: vec![C64::ZERO; nc],
            v: vec![C64::ZERO; nc],
            s: vec![C64::ZERO; nc],
            t: vec![C64::ZERO; nc],
            y: vec![C64::ZERO; nc],
            z: vec![C64::ZERO; nc],
        }
    }
}

/// Immutable source-surface geometry and finite-volume topology.
pub(super) struct VoronoiTopology {
    pub(super) offsets: Vec<usize>,
    /// `(neighbor_cell, edge_index, sign_from_i_to_j)` in CSR order.
    pub(super) neighbors: Vec<(u32, u32, f32)>,
    /// Compact neighbor cell IDs parallel to `neighbors` for dense SpMV / V-cycle cache locality.
    neighbor_cells: Vec<u32>,
    /// Exclusive end index of the strictly lower-triangular prefix (`j < i`) within
    /// `offsets[i]..offsets[i + 1]`. When `neighbors` is already partitioned as `[j < i | j > i]`
    /// (true for canonically sorted Voronoi edges), zero-initialized forward Gauss–Seidel skips
    /// the upper suffix bit-identically without reordering any row.
    lower_end: Vec<usize>,
    pub(super) areas_m2: Vec<f64>,
    pub(super) total_area_m2: f64,
    pub(super) radius_m: f64,
    pub(super) edge_lengths_m: Vec<f64>,
    pub(super) edge_geom_factor: Vec<f64>,
    pub(super) edge_normals: Vec<[f64; 3]>,
    pub(super) edge_cells: Vec<[u32; 2]>,
    /// Oriented Voronoi vertex endpoints `(v_start, v_end)` walking CCW around `edge_cells[0]`.
    pub(super) edge_ccw_vertices: Vec<[u32; 2]>,
    pub(super) vertex_count: usize,
    pub(super) cell_lat_rad: Vec<f64>,
    pub(super) cell_east: Vec<[f64; 3]>,
    pub(super) cell_north: Vec<[f64; 3]>,
    pub(super) cell_radial: Vec<[f64; 3]>,
    pub(super) terrain_gradient: Vec<[f64; 3]>,
    pub(super) global_coarse: CoarseGraph,
}

impl VoronoiTopology {
    pub(super) fn build(
        surface: &SphericalSurfaceSnapshot,
        orography_m: &[f64],
        cancellation: &BuildCancellation,
    ) -> Result<Self, AtlasGenerationError> {
        let cells = surface.cells();
        let edges = surface.edges();
        let vertices = surface.vertices();
        let n = cells.len();
        let radius_m = surface.radius().get();

        let mut degrees = vec![0usize; n];
        for edge in edges {
            degrees[edge.cells[0].raw() as usize] += 1;
            degrees[edge.cells[1].raw() as usize] += 1;
        }
        let mut offsets = Vec::with_capacity(n + 1);
        let mut cursor = 0usize;
        for &deg in &degrees {
            offsets.push(cursor);
            cursor += deg;
        }
        offsets.push(cursor);
        let mut neighbors = vec![(0u32, 0u32, 0.0f32); cursor];
        let mut fill = offsets[..n].to_vec();

        let mut edge_lengths_m = Vec::with_capacity(edges.len());
        let mut edge_geom_factor = Vec::with_capacity(edges.len());
        let mut edge_normals = Vec::with_capacity(edges.len());
        let mut edge_cells = Vec::with_capacity(edges.len());
        let mut edge_ccw_vertices = Vec::with_capacity(edges.len());

        for (edge_idx, edge) in edges.iter().enumerate() {
            if edge_idx % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let a = edge.cells[0].raw();
            let b = edge.cells[1].raw();
            let length = edge.length.get();
            let dist = edge.center_distance.get().max(1.0);
            let normal = edge.normal_from_first.components();
            let mid = edge.midpoint.components();
            let t_ccw = cross(mid, normal);
            let v0 = edge.vertices[0].raw();
            let v1 = edge.vertices[1].raw();
            let p0 = vertices[v0 as usize].position.components();
            let p1 = vertices[v1 as usize].position.components();
            let dv = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
            let oriented = if dot(dv, t_ccw) >= 0.0 {
                [v0, v1]
            } else {
                [v1, v0]
            };

            edge_lengths_m.push(length);
            edge_geom_factor.push(length / dist);
            edge_normals.push(normal);
            edge_cells.push([a, b]);
            edge_ccw_vertices.push(oriented);

            neighbors[fill[a as usize]] = (b, edge_idx as u32, 1.0);
            fill[a as usize] += 1;
            neighbors[fill[b as usize]] = (a, edge_idx as u32, -1.0);
            fill[b as usize] += 1;
        }

        let mut areas_m2 = Vec::with_capacity(n);
        let mut total_area_m2 = 0.0;
        let mut cell_lat_rad = Vec::with_capacity(n);
        let mut cell_east = Vec::with_capacity(n);
        let mut cell_north = Vec::with_capacity(n);
        let mut cell_radial = Vec::with_capacity(n);
        for (i, cell) in cells.iter().enumerate() {
            if i % 1024 == 0 {
                check_cancelled(cancellation)?;
            }
            let area = cell.area.get();
            areas_m2.push(area);
            total_area_m2 += area;
            let radial = cell.centroid.components();
            let (east, north) = canonical_east_north_basis(cell.centroid);
            cell_lat_rad.push(radial[2].clamp(-1.0, 1.0).asin());
            cell_east.push(east);
            cell_north.push(north);
            cell_radial.push(radial);
        }

        let global_coarse = build_coarse_graph(&offsets, &neighbors, n, None);
        let neighbor_cells: Vec<u32> = neighbors.iter().map(|&(j, _, _)| j).collect();
        let mut lower_end = Vec::with_capacity(n);
        for i in 0..n {
            let start = offsets[i];
            let end = offsets[i + 1];
            let i_u32 = i as u32;
            let mut split = start;
            while split < end && neighbor_cells[split] < i_u32 {
                split += 1;
            }
            if neighbor_cells[split..end].iter().all(|&j| j >= i_u32) {
                lower_end.push(split);
            } else {
                lower_end.push(end);
            }
        }
        let mut topo = Self {
            offsets,
            neighbors,
            neighbor_cells,
            lower_end,
            areas_m2,
            total_area_m2,
            radius_m,
            edge_lengths_m,
            edge_geom_factor,
            edge_normals,
            edge_cells,
            edge_ccw_vertices,
            vertex_count: vertices.len(),
            cell_lat_rad,
            cell_east,
            cell_north,
            cell_radial,
            terrain_gradient: vec![[0.0; 3]; n],
            global_coarse,
        };
        topo.terrain_gradient = topo.gradient_tangent(orography_m);
        Ok(topo)
    }

    pub(super) fn build_masked_coarse(&self, active: &[bool]) -> CoarseGraph {
        build_coarse_graph(
            &self.offsets,
            &self.neighbors,
            self.areas_m2.len(),
            Some(active),
        )
    }

    /// Gauss–Green finite-volume tangent gradient on the Voronoi surface.
    pub(super) fn gradient_tangent(&self, field: &[f64]) -> Vec<[f64; 3]> {
        let n = self.areas_m2.len();
        let mut grad = vec![[0.0; 3]; n];
        for i in 0..n {
            let fi = field[i];
            let inv_area = 1.0 / self.areas_m2[i];
            let mut acc = [0.0_f64; 3];
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let df = 0.5 * (field[j as usize] - fi);
                let w = df * self.edge_lengths_m[edge_idx as usize] * f64::from(sign);
                let normal = self.edge_normals[edge_idx as usize];
                acc[0] += w * normal[0];
                acc[1] += w * normal[1];
                acc[2] += w * normal[2];
            }
            let raw = [acc[0] * inv_area, acc[1] * inv_area, acc[2] * inv_area];
            grad[i] = project_tangent(raw, self.cell_radial[i]);
        }
        grad
    }

    /// Finite-volume surface divergence `nabla . F` via Gauss's theorem on Voronoi cells.
    pub(super) fn divergence_tangent(&self, vector_field: &[[f64; 3]]) -> Vec<f64> {
        let n = self.areas_m2.len();
        let mut div = vec![0.0_f64; n];
        for i in 0..n {
            let vi = vector_field[i];
            let mut acc = 0.0_f64;
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let vj = vector_field[j as usize];
                let v_mid = [
                    0.5 * (vi[0] + vj[0]),
                    0.5 * (vi[1] + vj[1]),
                    0.5 * (vi[2] + vj[2]),
                ];
                let e = edge_idx as usize;
                let un = dot(v_mid, self.edge_normals[e]) * f64::from(sign);
                acc += un * self.edge_lengths_m[e];
            }
            div[i] = acc / self.areas_m2[i];
        }
        div
    }

    /// Finite-volume surface curl `(nabla x F) . r_hat` via Stokes' theorem on Voronoi cells.
    pub(super) fn curl_radial(&self, vector_field: &[[f64; 3]]) -> Vec<f64> {
        let n = self.areas_m2.len();
        let mut curl = vec![0.0_f64; n];
        for i in 0..n {
            let vi = vector_field[i];
            let radial = self.cell_radial[i];
            let mut acc = 0.0_f64;
            for &(j, edge_idx, sign) in &self.neighbors[self.offsets[i]..self.offsets[i + 1]] {
                let vj = vector_field[j as usize];
                let v_mid = [
                    0.5 * (vi[0] + vj[0]),
                    0.5 * (vi[1] + vj[1]),
                    0.5 * (vi[2] + vj[2]),
                ];
                let n_out = [
                    self.edge_normals[edge_idx as usize][0] * f64::from(sign),
                    self.edge_normals[edge_idx as usize][1] * f64::from(sign),
                    self.edge_normals[edge_idx as usize][2] * f64::from(sign),
                ];
                // Counterclockwise tangent around cell i is `r_hat x n_out`.
                let t_ccw = cross(radial, n_out);
                acc += dot(v_mid, t_ccw) * self.edge_lengths_m[edge_idx as usize];
            }
            curl[i] = acc / self.areas_m2[i];
        }
        curl
    }

    /// Solves real sparse linear system `A x = b` via 2-level Galerkin-preconditioned
    /// BiCGSTAB (van der Vorst 1992), verifying true relative residual `<= rel_tol`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn solve_real_bicgstab(
        &self,
        mat: &RealGraphMatrix,
        rhs: &[f64],
        initial_guess: &[f64],
        coarse: &CoarseGraph,
        rel_tol: f64,
        label: &str,
        cancellation: &BuildCancellation,
    ) -> Result<(Vec<f64>, LinearSolveStats), AtlasGenerationError> {
        let mut x = initial_guess.to_vec();
        let mut scratch = RealBicgstabScratch::new(self.areas_m2.len(), coarse);
        let stats = self.solve_real_bicgstab_in_place(
            &mat.diag,
            &mat.off,
            rhs,
            &mut x,
            coarse,
            &mut scratch,
            rel_tol,
            label,
            cancellation,
        )?;
        Ok((x, stats))
    }

    /// Precomputes the Galerkin coarse off-diagonal and intra-aggregate off-diagonal sum
    /// when `fine_off` is invariant across repeated solves (e.g. Newton/Picard passes).
    pub(super) fn precompute_coarse_real_off(
        &self,
        fine_off: &[f64],
        coarse: &CoarseGraph,
        scratch: &mut RealBicgstabScratch,
    ) {
        scratch.coarse_off_diag.fill(0.0);
        scratch.coarse_off.fill(0.0);
        let fine_to_coarse = &coarse.fine_edge_to_coarse;
        for i in 0..self.areas_m2.len() {
            let ci = coarse.cell_to_coarse[i];
            if ci == u32::MAX {
                continue;
            }
            let ci_u = ci as usize;
            for k in self.offsets[i]..self.offsets[i + 1] {
                let slot = fine_to_coarse[k];
                if slot == COARSE_SLOT_INACTIVE {
                    continue;
                }
                if slot == COARSE_SLOT_DIAG {
                    scratch.coarse_off_diag[ci_u] += fine_off[k];
                } else {
                    scratch.coarse_off[slot as usize] += fine_off[k];
                }
            }
        }
        scratch.coarse_off_cached = true;
    }

    /// In-place BiCGSTAB reusing caller-owned matrix slices and Krylov/V-cycle scratch buffers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn solve_real_bicgstab_in_place(
        &self,
        diag: &[f64],
        off: &[f64],
        rhs: &[f64],
        x: &mut [f64],
        coarse: &CoarseGraph,
        scratch: &mut RealBicgstabScratch,
        rel_tol: f64,
        label: &str,
        cancellation: &BuildCancellation,
    ) -> Result<LinearSolveStats, AtlasGenerationError> {
        let n = self.areas_m2.len();
        let b_norm = l2_norm_real(rhs);
        if b_norm == 0.0 {
            x.fill(0.0);
            return Ok(LinearSolveStats {
                iterations: 1,
                initial_residual: 0.0,
                final_residual: 0.0,
            });
        }
        self.spmv_real(diag, off, x, &mut scratch.ax);
        for i in 0..n {
            scratch.r[i] = rhs[i] - scratch.ax[i];
        }
        let initial_residual = l2_norm_real(&scratch.r) / b_norm;
        if initial_residual <= rel_tol {
            return Ok(LinearSolveStats {
                iterations: 1,
                initial_residual,
                final_residual: initial_residual,
            });
        }

        if scratch.coarse_off_cached {
            scratch
                .coarse_diag
                .copy_from_slice(&scratch.coarse_off_diag);
            for (i, &d) in diag.iter().enumerate() {
                let ci = coarse.cell_to_coarse[i];
                if ci != u32::MAX {
                    scratch.coarse_diag[ci as usize] += d;
                }
            }
        } else {
            self.assemble_coarse_real(
                diag,
                off,
                coarse,
                &mut scratch.coarse_diag,
                &mut scratch.coarse_off,
            );
        }
        for (slot, &d) in scratch.inv_diag.iter_mut().zip(diag.iter()) {
            *slot = if d != 0.0 { 1.0 / d } else { 0.0 };
        }
        for (slot, &d) in scratch
            .coarse_inv_diag
            .iter_mut()
            .zip(scratch.coarse_diag.iter())
        {
            *slot = if d != 0.0 { 1.0 / d } else { 0.0 };
        }
        scratch.r_hat.copy_from_slice(&scratch.r);
        scratch.p.fill(0.0);
        scratch.v.fill(0.0);
        let mut rho_prev = 1.0_f64;
        let mut alpha = 1.0_f64;
        let mut omega = 1.0_f64;
        let mut iterations = 0u64;
        let mut rel_res = initial_residual;

        for iter in 1..=DIAGNOSTIC_LINEAR_MAX_ITERATIONS {
            if iter % 4 == 0 {
                check_cancelled(cancellation)?;
            }
            iterations = u64::from(iter);
            let rho = dot_real(&scratch.r_hat, &scratch.r);
            if rho.abs() <= 1.0e-300 {
                break;
            }
            if iter == 1 {
                scratch.p.copy_from_slice(&scratch.r);
            } else {
                let beta = (rho / rho_prev) * (alpha / omega);
                for i in 0..n {
                    scratch.p[i] = scratch.r[i] + beta * (scratch.p[i] - omega * scratch.v[i]);
                }
            }
            self.apply_vcycle_real(diag, off, coarse, scratch, true);
            self.spmv_real(diag, off, &scratch.y, &mut scratch.v);
            let r_hat_v = dot_real(&scratch.r_hat, &scratch.v);
            if r_hat_v.abs() <= 1.0e-300 {
                break;
            }
            alpha = rho / r_hat_v;
            for i in 0..n {
                scratch.s[i] = scratch.r[i] - alpha * scratch.v[i];
            }
            let s_rel = l2_norm_real(&scratch.s) / b_norm;
            if s_rel <= rel_tol {
                for i in 0..n {
                    x[i] += alpha * scratch.y[i];
                }
                rel_res = s_rel;
                break;
            }
            self.apply_vcycle_real(diag, off, coarse, scratch, false);
            self.spmv_real(diag, off, &scratch.z, &mut scratch.t);
            let tt = dot_real(&scratch.t, &scratch.t);
            if tt <= 1.0e-300 {
                for i in 0..n {
                    x[i] += alpha * scratch.y[i];
                }
                rel_res = s_rel;
                break;
            }
            omega = dot_real(&scratch.t, &scratch.s) / tt;
            for i in 0..n {
                x[i] += alpha * scratch.y[i] + omega * scratch.z[i];
                scratch.r[i] = scratch.s[i] - omega * scratch.t[i];
            }
            rel_res = l2_norm_real(&scratch.r) / b_norm;
            if rel_res <= rel_tol {
                break;
            }
            if omega.abs() <= 1.0e-300 {
                break;
            }
            rho_prev = rho;
        }

        // Verify true unpreconditioned residual directly against `A x - b`.
        self.spmv_real(diag, off, x, &mut scratch.ax);
        let mut true_sq = 0.0_f64;
        for i in 0..n {
            let d = rhs[i] - scratch.ax[i];
            true_sq += d * d;
        }
        let mut true_res = true_sq.sqrt() / b_norm;
        if !true_res.is_finite() || true_res > rel_tol {
            // BiCGSTAB can stagnate on advection-dominated skew-symmetric operators such as
            // re-entrant circumpolar ocean channels (e.g., an unbroken zonal land belt from
            // authored contours) because degree-1 real residual polynomials struggle with
            // eigenvalues near the imaginary axis (Saad 2003, §7.4.2). Fall back to
            // right-preconditioned Flexible GMRES(32) (Saad 1993, *SIAM J. Sci. Stat. Comput.*
            // 14(2), 461–469), which handles the nonlinear coarse-Krylov V-cycle preconditioner
            // exactly and preserves bit-for-bit results on every system where BiCGSTAB converges.
            if !true_res.is_finite() || true_res > initial_residual {
                x.fill(0.0);
            }
            let (fgmres_iters, fgmres_res) = self.solve_real_fgmres_fallback(
                diag,
                off,
                rhs,
                b_norm,
                x,
                coarse,
                scratch,
                rel_tol,
                cancellation,
            )?;
            iterations = iterations.saturating_add(fgmres_iters);
            true_res = fgmres_res;
        }
        if !true_res.is_finite() || true_res > rel_tol {
            return Err(AtlasGenerationError::Geometry(format!(
                "diagnostic {label} linear solve failed to converge: rel_res={true_res:.3e} (iter={iterations}, last_krylov={rel_res:.3e})"
            )));
        }
        Ok(LinearSolveStats {
            iterations,
            initial_residual,
            final_residual: true_res.min(initial_residual),
        })
    }

    /// Right-preconditioned restarted Flexible GMRES(32) fallback (Saad 1993,
    /// *SIAM J. Sci. Stat. Comput.* 14(2), 461–469) invoked only when BiCGSTAB fails
    /// to reach `rel_tol`. Returns `(fgmres_iterations, true_relative_residual)`.
    #[allow(clippy::too_many_arguments)]
    fn solve_real_fgmres_fallback(
        &self,
        diag: &[f64],
        off: &[f64],
        rhs: &[f64],
        b_norm: f64,
        x: &mut [f64],
        coarse: &CoarseGraph,
        scratch: &mut RealBicgstabScratch,
        rel_tol: f64,
        cancellation: &BuildCancellation,
    ) -> Result<(u64, f64), AtlasGenerationError> {
        const RESTART: usize = 32;
        const MAX_CYCLES: usize = 8;

        let n = self.areas_m2.len();
        let mut v = vec![vec![0.0_f64; n]; RESTART + 1];
        let mut z = vec![vec![0.0_f64; n]; RESTART];
        let mut w = vec![0.0_f64; n];
        let mut h = [[0.0_f64; RESTART + 1]; RESTART];
        let mut cs = [0.0_f64; RESTART];
        let mut sn = [0.0_f64; RESTART];
        let mut g = [0.0_f64; RESTART + 1];
        let mut y = [0.0_f64; RESTART];
        let mut total_iters = 0u64;

        for _cycle in 0..MAX_CYCLES {
            check_cancelled(cancellation)?;
            self.spmv_real(diag, off, x, &mut scratch.ax);
            let mut r_sq = 0.0_f64;
            for i in 0..n {
                let d = rhs[i] - scratch.ax[i];
                scratch.r[i] = d;
                r_sq += d * d;
            }
            let beta = r_sq.sqrt();
            if !beta.is_finite() || beta / b_norm <= rel_tol {
                return Ok((total_iters, beta / b_norm));
            }
            let inv_beta = 1.0 / beta;
            for i in 0..n {
                v[0][i] = scratch.r[i] * inv_beta;
            }
            g.fill(0.0);
            g[0] = beta;

            let mut k_done = 0usize;
            for j in 0..RESTART {
                if j % 4 == 0 {
                    check_cancelled(cancellation)?;
                }
                scratch.p.copy_from_slice(&v[j]);
                self.apply_vcycle_real(diag, off, coarse, scratch, true);
                z[j].copy_from_slice(&scratch.y);
                self.spmv_real(diag, off, &z[j], &mut w);

                // Modified Gram–Schmidt with one reorthogonalization pass for stability on
                // strongly non-normal / advection-dominated operators.
                h[j].fill(0.0);
                for (i, vi) in v.iter().enumerate().take(j + 1) {
                    let hij = dot_real(&w, vi);
                    h[j][i] = hij;
                    for (wi, &vij) in w.iter_mut().zip(vi.iter()) {
                        *wi -= hij * vij;
                    }
                }
                for (i, vi) in v.iter().enumerate().take(j + 1) {
                    let dh = dot_real(&w, vi);
                    h[j][i] += dh;
                    for (wi, &vij) in w.iter_mut().zip(vi.iter()) {
                        *wi -= dh * vij;
                    }
                }

                let h_next = l2_norm_real(&w);
                h[j][j + 1] = h_next;
                if h_next > 1.0e-300 {
                    let inv_h = 1.0 / h_next;
                    for (dst, &wi) in v[j + 1].iter_mut().zip(w.iter()) {
                        *dst = wi * inv_h;
                    }
                }

                for i in 0..j {
                    let tmp = cs[i] * h[j][i] + sn[i] * h[j][i + 1];
                    h[j][i + 1] = -sn[i] * h[j][i] + cs[i] * h[j][i + 1];
                    h[j][i] = tmp;
                }
                let denom = h[j][j].hypot(h[j][j + 1]);
                if denom <= 1.0e-300 {
                    cs[j] = 1.0;
                    sn[j] = 0.0;
                } else {
                    cs[j] = h[j][j] / denom;
                    sn[j] = h[j][j + 1] / denom;
                }
                h[j][j] = cs[j] * h[j][j] + sn[j] * h[j][j + 1];
                h[j][j + 1] = 0.0;
                let g_next = -sn[j] * g[j];
                g[j] *= cs[j];
                g[j + 1] = g_next;

                k_done = j + 1;
                total_iters += 1;
                if g[j + 1].abs() / b_norm <= rel_tol || h_next <= 1.0e-300 {
                    break;
                }
            }

            y[..k_done].fill(0.0);
            for i in (0..k_done).rev() {
                let mut sum = g[i];
                for j in (i + 1)..k_done {
                    sum -= h[j][i] * y[j];
                }
                let pivot = h[i][i];
                if pivot.abs() <= 1.0e-300 {
                    y[i] = 0.0;
                } else {
                    y[i] = sum / pivot;
                }
            }
            for (zj, &yj) in z.iter().zip(y.iter()).take(k_done) {
                for (xi, &zji) in x.iter_mut().zip(zj.iter()) {
                    *xi += yj * zji;
                }
            }
            if g[k_done].abs() / b_norm <= rel_tol {
                break;
            }
        }

        self.spmv_real(diag, off, x, &mut scratch.ax);
        let mut true_sq = 0.0_f64;
        for i in 0..n {
            let d = rhs[i] - scratch.ax[i];
            true_sq += d * d;
        }
        Ok((total_iters, true_sq.sqrt() / b_norm))
    }

    /// Solves complex sparse linear system `A z = b` via 2-level Galerkin-preconditioned
    /// complex BiCGSTAB, verifying true relative residual `<= tol`.
    pub(super) fn solve_complex_bicgstab(
        &self,
        mat: &ComplexGraphMatrix,
        rhs: &[C64],
        coarse: &CoarseGraph,
        label: &str,
        cancellation: &BuildCancellation,
    ) -> Result<(Vec<C64>, LinearSolveStats), AtlasGenerationError> {
        let n = self.areas_m2.len();
        let mut x = vec![C64::ZERO; n];
        let b_norm = l2_norm_complex(rhs);
        if b_norm == 0.0 {
            return Ok((
                x,
                LinearSolveStats {
                    iterations: 1,
                    initial_residual: 0.0,
                    final_residual: 0.0,
                },
            ));
        }
        let mut r = rhs.to_vec();
        let initial_residual = 1.0;
        let coarse_mat = self.assemble_coarse_complex(mat, coarse);
        let mut c_scratch = ComplexCoarseScratch::new(&mat.diag, &coarse_mat.diag);

        let r_hat = r.clone();
        let mut p = vec![C64::ZERO; n];
        let mut v = vec![C64::ZERO; n];
        let mut s = vec![C64::ZERO; n];
        let mut t = vec![C64::ZERO; n];
        let mut y = vec![C64::ZERO; n];
        let mut z = vec![C64::ZERO; n];
        let mut rho_prev = C64::ONE;
        let mut alpha = C64::ONE;
        let mut omega = C64::ONE;
        let mut iterations = 0u64;
        let mut rel_res = initial_residual;

        for iter in 1..=DIAGNOSTIC_LINEAR_MAX_ITERATIONS {
            if iter % 4 == 0 {
                check_cancelled(cancellation)?;
            }
            iterations = u64::from(iter);
            let rho = dot_hermitian(&r_hat, &r);
            if rho.norm_sq() <= 1.0e-300 {
                break;
            }
            if iter == 1 {
                p.copy_from_slice(&r);
            } else {
                let beta = rho.div(rho_prev).mul(alpha.div(omega));
                for i in 0..n {
                    p[i] = r[i].add(beta.mul(p[i].sub(omega.mul(v[i]))));
                }
            }
            self.apply_vcycle_complex(mat, coarse, &coarse_mat, &p, &mut y, &mut c_scratch);
            self.spmv_complex(mat, &y, &mut v);
            let r_hat_v = dot_hermitian(&r_hat, &v);
            if r_hat_v.norm_sq() <= 1.0e-300 {
                break;
            }
            alpha = rho.div(r_hat_v);
            for i in 0..n {
                s[i] = r[i].sub(alpha.mul(v[i]));
            }
            let s_rel = l2_norm_complex(&s) / b_norm;
            if s_rel <= DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
                for i in 0..n {
                    x[i] = x[i].add(alpha.mul(y[i]));
                }
                rel_res = s_rel;
                break;
            }
            self.apply_vcycle_complex(mat, coarse, &coarse_mat, &s, &mut z, &mut c_scratch);
            self.spmv_complex(mat, &z, &mut t);
            let tt = dot_hermitian(&t, &t);
            if tt.norm_sq() <= 1.0e-300 {
                for i in 0..n {
                    x[i] = x[i].add(alpha.mul(y[i]));
                }
                rel_res = s_rel;
                break;
            }
            omega = dot_hermitian(&t, &s).div(tt);
            for i in 0..n {
                x[i] = x[i].add(alpha.mul(y[i])).add(omega.mul(z[i]));
                r[i] = s[i].sub(omega.mul(t[i]));
            }
            rel_res = l2_norm_complex(&r) / b_norm;
            if rel_res <= DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
                break;
            }
            if omega.norm_sq() <= 1.0e-300 {
                break;
            }
            rho_prev = rho;
        }

        let mut ax = vec![C64::ZERO; n];
        self.spmv_complex(mat, &x, &mut ax);
        let mut true_sq = 0.0_f64;
        for i in 0..n {
            true_sq += rhs[i].sub(ax[i]).norm_sq();
        }
        let true_res = true_sq.sqrt() / b_norm;
        if !true_res.is_finite() || true_res > DIAGNOSTIC_LINEAR_RELATIVE_TOLERANCE {
            return Err(AtlasGenerationError::Geometry(format!(
                "diagnostic {label} complex linear solve failed to converge: rel_res={true_res:.3e} (iter={iterations}, last_krylov={rel_res:.3e})"
            )));
        }
        Ok((
            x,
            LinearSolveStats {
                iterations,
                initial_residual,
                final_residual: true_res.min(initial_residual),
            },
        ))
    }

    fn spmv_real(&self, diag: &[f64], off: &[f64], x: &[f64], out: &mut [f64]) {
        let nb = &self.neighbor_cells;
        for i in 0..diag.len() {
            let mut acc = diag[i] * x[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                acc += off[k] * x[nb[k] as usize];
            }
            out[i] = acc;
        }
    }

    fn spmv_complex(&self, mat: &ComplexGraphMatrix, x: &[C64], out: &mut [C64]) {
        let nb = &self.neighbor_cells;
        for i in 0..mat.diag.len() {
            let mut acc = mat.diag[i].mul(x[i]);
            for k in self.offsets[i]..self.offsets[i + 1] {
                acc = acc.add(x[nb[k] as usize].scale(mat.off[k]));
            }
            out[i] = acc;
        }
    }

    fn assemble_coarse_real(
        &self,
        fine_diag: &[f64],
        fine_off: &[f64],
        coarse: &CoarseGraph,
        diag: &mut [f64],
        off: &mut [f64],
    ) {
        diag.fill(0.0);
        off.fill(0.0);
        let fine_to_coarse = &coarse.fine_edge_to_coarse;
        for (i, &d) in fine_diag.iter().enumerate() {
            let ci = coarse.cell_to_coarse[i];
            if ci == u32::MAX {
                continue;
            }
            let ci_u = ci as usize;
            diag[ci_u] += d;
            for k in self.offsets[i]..self.offsets[i + 1] {
                let slot = fine_to_coarse[k];
                if slot == COARSE_SLOT_INACTIVE {
                    continue;
                }
                if slot == COARSE_SLOT_DIAG {
                    diag[ci_u] += fine_off[k];
                } else {
                    off[slot as usize] += fine_off[k];
                }
            }
        }
    }

    fn assemble_coarse_complex(
        &self,
        mat: &ComplexGraphMatrix,
        coarse: &CoarseGraph,
    ) -> CoarseComplexMatrix {
        let nc = coarse.coarse_count;
        let mut diag = vec![C64::ZERO; nc];
        let mut off = vec![0.0_f64; coarse.coarse_neighbors.len()];
        let fine_to_coarse = &coarse.fine_edge_to_coarse;
        for i in 0..mat.diag.len() {
            let ci = coarse.cell_to_coarse[i];
            if ci == u32::MAX {
                continue;
            }
            let ci_u = ci as usize;
            diag[ci_u] = diag[ci_u].add(mat.diag[i]);
            for k in self.offsets[i]..self.offsets[i + 1] {
                let slot = fine_to_coarse[k];
                if slot == COARSE_SLOT_INACTIVE {
                    continue;
                }
                if slot == COARSE_SLOT_DIAG {
                    diag[ci_u].re += mat.off[k];
                } else {
                    off[slot as usize] += mat.off[k];
                }
            }
        }
        CoarseComplexMatrix { diag, off }
    }

    fn apply_vcycle_real(
        &self,
        diag: &[f64],
        off: &[f64],
        coarse: &CoarseGraph,
        scratch: &mut RealBicgstabScratch,
        use_p_to_y: bool,
    ) {
        let (rhs, out): (&[f64], &mut [f64]) = if use_p_to_y {
            (&scratch.p, &mut scratch.y)
        } else {
            (&scratch.s, &mut scratch.z)
        };
        let n = diag.len();
        let nb = &self.neighbor_cells;
        out.fill(0.0);
        // Forward Gauss–Seidel pre-smooth starting from `out = 0`: every `j >= i` is
        // identically zero, so iterating only the lower-triangular prefix is bit-exact.
        for i in 0..n {
            let inv_d = scratch.inv_diag[i];
            if inv_d == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.lower_end[i] {
                sum -= off[k] * out[nb[k] as usize];
            }
            out[i] = sum * inv_d;
        }
        // Restrict residual `r_c = P^T (rhs - A out)`.
        if coarse.coarse_count > 0 {
            scratch.rc.fill(0.0);
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci == u32::MAX {
                    continue;
                }
                let mut ax_i = diag[i] * out[i];
                for k in self.offsets[i]..self.offsets[i + 1] {
                    ax_i += off[k] * out[nb[k] as usize];
                }
                scratch.rc[ci as usize] += rhs[i] - ax_i;
            }
            solve_coarse_real_in_place(
                coarse,
                &scratch.coarse_diag,
                &scratch.coarse_inv_diag,
                &scratch.coarse_off,
                &scratch.rc,
                &mut scratch.c_x,
                &mut scratch.c_r,
                &mut scratch.c_r_hat,
                &mut scratch.c_p,
                &mut scratch.c_v,
                &mut scratch.c_s,
                &mut scratch.c_t,
                &mut scratch.c_y,
                &mut scratch.c_z,
            );
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci != u32::MAX {
                    out[i] += scratch.c_x[ci as usize];
                }
            }
        }
        // Backward Gauss–Seidel post-smooth.
        for i in (0..n).rev() {
            let inv_d = scratch.inv_diag[i];
            if inv_d == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum -= off[k] * out[nb[k] as usize];
            }
            out[i] = sum * inv_d;
        }
    }

    fn apply_vcycle_complex(
        &self,
        mat: &ComplexGraphMatrix,
        coarse: &CoarseGraph,
        coarse_mat: &CoarseComplexMatrix,
        rhs: &[C64],
        out: &mut [C64],
        c_scratch: &mut ComplexCoarseScratch,
    ) {
        let n = mat.diag.len();
        let nb = &self.neighbor_cells;
        out.fill(C64::ZERO);
        for i in 0..n {
            let inv_d = c_scratch.fine_inv_diag[i];
            if inv_d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.lower_end[i] {
                sum = sum.sub(out[nb[k] as usize].scale(mat.off[k]));
            }
            out[i] = sum.mul(inv_d);
        }
        if coarse.coarse_count > 0 {
            c_scratch.rc.fill(C64::ZERO);
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci == u32::MAX {
                    continue;
                }
                let mut ax_i = mat.diag[i].mul(out[i]);
                for k in self.offsets[i]..self.offsets[i + 1] {
                    ax_i = ax_i.add(out[nb[k] as usize].scale(mat.off[k]));
                }
                c_scratch.rc[ci as usize] = c_scratch.rc[ci as usize].add(rhs[i].sub(ax_i));
            }
            solve_coarse_complex_in_place(coarse, coarse_mat, c_scratch);
            for i in 0..n {
                let ci = coarse.cell_to_coarse[i];
                if ci != u32::MAX {
                    out[i] = out[i].add(c_scratch.x[ci as usize]);
                }
            }
        }
        for i in (0..n).rev() {
            let inv_d = c_scratch.fine_inv_diag[i];
            if inv_d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs[i];
            for k in self.offsets[i]..self.offsets[i + 1] {
                sum = sum.sub(out[nb[k] as usize].scale(mat.off[k]));
            }
            out[i] = sum.mul(inv_d);
        }
    }
}

struct CoarseComplexMatrix {
    diag: Vec<C64>,
    off: Vec<f64>,
}

#[allow(clippy::too_many_arguments)]
fn solve_coarse_real_in_place(
    coarse: &CoarseGraph,
    diag: &[f64],
    inv_diag: &[f64],
    off: &[f64],
    rhs: &[f64],
    x: &mut [f64],
    r: &mut [f64],
    r_hat: &mut [f64],
    p: &mut [f64],
    v: &mut [f64],
    s: &mut [f64],
    t: &mut [f64],
    y: &mut [f64],
    z: &mut [f64],
) {
    let nc = coarse.coarse_count;
    x.fill(0.0);
    let b_norm = l2_norm_real(rhs);
    if b_norm == 0.0 {
        return;
    }
    let spmv = |vec_in: &[f64], out: &mut [f64]| {
        for i in 0..nc {
            let mut acc = diag[i] * vec_in[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                acc += off[k] * vec_in[coarse.coarse_neighbors[k] as usize];
            }
            out[i] = acc;
        }
    };
    let sgs_precond = |rhs_vec: &[f64], out: &mut [f64]| {
        out.fill(0.0);
        for i in 0..nc {
            let inv_d = inv_diag[i];
            if inv_d == 0.0 {
                continue;
            }
            let mut sum = rhs_vec[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_lower_end[i] {
                sum -= off[k] * out[coarse.coarse_neighbors[k] as usize];
            }
            out[i] = sum * inv_d;
        }
        for i in (0..nc).rev() {
            let inv_d = inv_diag[i];
            if inv_d == 0.0 {
                continue;
            }
            let mut sum = rhs_vec[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                sum -= off[k] * out[coarse.coarse_neighbors[k] as usize];
            }
            out[i] = sum * inv_d;
        }
    };
    r.copy_from_slice(rhs);
    r_hat.copy_from_slice(rhs);
    p.fill(0.0);
    v.fill(0.0);
    let mut rho_prev = 1.0_f64;
    let mut alpha = 1.0_f64;
    let mut omega = 1.0_f64;
    for iter in 1..=DIAGNOSTIC_COARSE_V_CYCLE_MAX_ITERATIONS {
        let rho = dot_real(r_hat, r);
        if rho.abs() <= 1.0e-300 {
            break;
        }
        if iter == 1 {
            p.copy_from_slice(r);
        } else {
            let beta = (rho / rho_prev) * (alpha / omega);
            for i in 0..nc {
                p[i] = r[i] + beta * (p[i] - omega * v[i]);
            }
        }
        sgs_precond(p, y);
        spmv(y, v);
        let r_hat_v = dot_real(r_hat, v);
        if r_hat_v.abs() <= 1.0e-300 {
            break;
        }
        alpha = rho / r_hat_v;
        for i in 0..nc {
            s[i] = r[i] - alpha * v[i];
        }
        if l2_norm_real(s) <= DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE * b_norm {
            for i in 0..nc {
                x[i] += alpha * y[i];
            }
            break;
        }
        sgs_precond(s, z);
        spmv(z, t);
        let tt = dot_real(t, t);
        if tt <= 1.0e-300 {
            for i in 0..nc {
                x[i] += alpha * y[i];
            }
            break;
        }
        omega = dot_real(t, s) / tt;
        for i in 0..nc {
            x[i] += alpha * y[i] + omega * z[i];
            r[i] = s[i] - omega * t[i];
        }
        if l2_norm_real(r) <= DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE * b_norm
            || omega.abs() <= 1.0e-300
        {
            break;
        }
        rho_prev = rho;
    }
}

fn solve_coarse_complex_in_place(
    coarse: &CoarseGraph,
    mat: &CoarseComplexMatrix,
    sc: &mut ComplexCoarseScratch,
) {
    let nc = coarse.coarse_count;
    sc.x.fill(C64::ZERO);
    let b_norm = l2_norm_complex(&sc.rc);
    if b_norm == 0.0 {
        return;
    }
    let spmv = |v: &[C64], out: &mut [C64]| {
        for i in 0..nc {
            let mut acc = mat.diag[i].mul(v[i]);
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                acc = acc.add(v[coarse.coarse_neighbors[k] as usize].scale(mat.off[k]));
            }
            out[i] = acc;
        }
    };
    let sgs_precond = |rhs_vec: &[C64], inv_diag: &[C64], out: &mut [C64]| {
        out.fill(C64::ZERO);
        for i in 0..nc {
            let inv_d = inv_diag[i];
            if inv_d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs_vec[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_lower_end[i] {
                sum = sum.sub(out[coarse.coarse_neighbors[k] as usize].scale(mat.off[k]));
            }
            out[i] = sum.mul(inv_d);
        }
        for i in (0..nc).rev() {
            let inv_d = inv_diag[i];
            if inv_d.norm_sq() == 0.0 {
                continue;
            }
            let mut sum = rhs_vec[i];
            for k in coarse.coarse_offsets[i]..coarse.coarse_offsets[i + 1] {
                sum = sum.sub(out[coarse.coarse_neighbors[k] as usize].scale(mat.off[k]));
            }
            out[i] = sum.mul(inv_d);
        }
    };
    sc.r.copy_from_slice(&sc.rc);
    sc.r_hat.copy_from_slice(&sc.rc);
    sc.p.fill(C64::ZERO);
    sc.v.fill(C64::ZERO);
    let mut rho_prev = C64::ONE;
    let mut alpha = C64::ONE;
    let mut omega = C64::ONE;
    for iter in 1..=DIAGNOSTIC_COARSE_V_CYCLE_MAX_ITERATIONS {
        let rho = dot_hermitian(&sc.r_hat, &sc.r);
        if rho.norm_sq() <= 1.0e-300 {
            break;
        }
        if iter == 1 {
            sc.p.copy_from_slice(&sc.r);
        } else {
            let beta = rho.div(rho_prev).mul(alpha.div(omega));
            for i in 0..nc {
                sc.p[i] = sc.r[i].add(beta.mul(sc.p[i].sub(omega.mul(sc.v[i]))));
            }
        }
        sgs_precond(&sc.p, &sc.coarse_inv_diag, &mut sc.y);
        spmv(&sc.y, &mut sc.v);
        let r_hat_v = dot_hermitian(&sc.r_hat, &sc.v);
        if r_hat_v.norm_sq() <= 1.0e-300 {
            break;
        }
        alpha = rho.div(r_hat_v);
        for i in 0..nc {
            sc.s[i] = sc.r[i].sub(alpha.mul(sc.v[i]));
        }
        if l2_norm_complex(&sc.s) <= DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE * b_norm {
            for i in 0..nc {
                sc.x[i] = sc.x[i].add(alpha.mul(sc.y[i]));
            }
            break;
        }
        sgs_precond(&sc.s, &sc.coarse_inv_diag, &mut sc.z);
        spmv(&sc.z, &mut sc.t);
        let tt = dot_hermitian(&sc.t, &sc.t);
        if tt.norm_sq() <= 1.0e-300 {
            for i in 0..nc {
                sc.x[i] = sc.x[i].add(alpha.mul(sc.y[i]));
            }
            break;
        }
        omega = dot_hermitian(&sc.t, &sc.s).div(tt);
        for i in 0..nc {
            sc.x[i] = sc.x[i].add(alpha.mul(sc.y[i])).add(omega.mul(sc.z[i]));
            sc.r[i] = sc.s[i].sub(omega.mul(sc.t[i]));
        }
        if l2_norm_complex(&sc.r) <= DIAGNOSTIC_COARSE_V_CYCLE_RELATIVE_TOLERANCE * b_norm
            || omega.norm_sq() <= 1.0e-300
        {
            break;
        }
        rho_prev = rho;
    }
}

/// Deterministic greedy 2-hop graph aggregation producing `~n / 18` coarse nodes.
fn build_coarse_graph(
    offsets: &[usize],
    neighbors: &[(u32, u32, f32)],
    n: usize,
    active: Option<&[bool]>,
) -> CoarseGraph {
    let is_active = |i: usize| active.is_none_or(|mask| mask[i]);
    let mut cell_to_coarse = vec![u32::MAX; n];
    let mut coarse_count = 0u32;
    let mut frontier = Vec::new();
    for seed in 0..n {
        if !is_active(seed) || cell_to_coarse[seed] != u32::MAX {
            continue;
        }
        let c = coarse_count;
        coarse_count += 1;
        cell_to_coarse[seed] = c;
        frontier.clear();
        for &(nb, _, _) in &neighbors[offsets[seed]..offsets[seed + 1]] {
            let u = nb as usize;
            if is_active(u) && cell_to_coarse[u] == u32::MAX {
                cell_to_coarse[u] = c;
                frontier.push(u);
            }
        }
        for &u in &frontier {
            for &(nb, _, _) in &neighbors[offsets[u]..offsets[u + 1]] {
                let v = nb as usize;
                if is_active(v) && cell_to_coarse[v] == u32::MAX {
                    cell_to_coarse[v] = c;
                }
            }
        }
    }

    let nc = coarse_count as usize;
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nc];
    for i in 0..n {
        let ci = cell_to_coarse[i];
        if ci == u32::MAX {
            continue;
        }
        for &(nb, _, _) in &neighbors[offsets[i]..offsets[i + 1]] {
            let cj = cell_to_coarse[nb as usize];
            if cj != u32::MAX && cj != ci {
                adj[ci as usize].push(cj);
            }
        }
    }
    let mut coarse_offsets = Vec::with_capacity(nc + 1);
    let mut coarse_lower_end = Vec::with_capacity(nc);
    let mut coarse_neighbors = Vec::new();
    for (ci, row) in adj.iter_mut().enumerate() {
        row.sort_unstable();
        row.dedup();
        let row_start = coarse_neighbors.len();
        coarse_offsets.push(row_start);
        let lower_count = row.partition_point(|&cj| (cj as usize) < ci);
        coarse_lower_end.push(row_start + lower_count);
        coarse_neighbors.extend_from_slice(row);
    }
    coarse_offsets.push(coarse_neighbors.len());
    let mut fine_edge_to_coarse = vec![COARSE_SLOT_INACTIVE; neighbors.len()];
    for i in 0..n {
        let ci = cell_to_coarse[i];
        if ci == u32::MAX {
            continue;
        }
        let ci_u = ci as usize;
        let row_start = coarse_offsets[ci_u];
        let row = &coarse_neighbors[row_start..coarse_offsets[ci_u + 1]];
        for k in offsets[i]..offsets[i + 1] {
            let cj = cell_to_coarse[neighbors[k].0 as usize];
            if cj == u32::MAX {
                continue;
            }
            if cj == ci {
                fine_edge_to_coarse[k] = COARSE_SLOT_DIAG;
            } else if let Ok(pos) = row.binary_search(&cj) {
                fine_edge_to_coarse[k] = (row_start + pos) as u32;
            }
        }
    }
    CoarseGraph {
        coarse_count: nc,
        cell_to_coarse,
        coarse_offsets,
        coarse_neighbors,
        coarse_lower_end,
        fine_edge_to_coarse,
    }
}

#[inline]
pub(super) fn project_tangent(vector: [f64; 3], radial: [f64; 3]) -> [f64; 3] {
    let r = dot(vector, radial);
    [
        vector[0] - r * radial[0],
        vector[1] - r * radial[1],
        vector[2] - r * radial[2],
    ]
}

#[inline]
fn dot_real(a: &[f64], b: &[f64]) -> f64 {
    let mut s = 0.0_f64;
    for i in 0..a.len() {
        s += a[i] * b[i];
    }
    s
}

#[inline]
fn l2_norm_real(a: &[f64]) -> f64 {
    dot_real(a, a).sqrt()
}

#[inline]
fn dot_hermitian(a: &[C64], b: &[C64]) -> C64 {
    let mut s = C64::ZERO;
    for i in 0..a.len() {
        s = s.add(a[i].conj().mul(b[i]));
    }
    s
}

#[inline]
fn l2_norm_complex(a: &[C64]) -> f64 {
    let mut s = 0.0_f64;
    for v in a {
        s += v.norm_sq();
    }
    s.sqrt()
}
