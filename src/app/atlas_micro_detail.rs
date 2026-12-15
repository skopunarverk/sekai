//! 展示层微地形重导出与共享顶点水体连通掩码修复。
//!
//! 数学求值器 [`AtlasMicroDetail`] 统一归属 [`crate::world::natural::atlas_micro_detail`]（SSOT），
//! 本模块仅保留依赖展示顶点类型 `AtlasDisplayVertex` 的拓扑修补逻辑。

use crate::view::AtlasDisplayVertex;
pub(super) use crate::world::natural::AtlasMicroDetail;

/// Repairs connectivity on the shared Atlas vertices before flat lake planes are bound.
pub(super) fn repair_water_masks(vertices: &mut [AtlasDisplayVertex], triangles: &[u32]) {
    const FULL_LAKE: f32 = 0.999;
    if !vertices.iter().any(|v| v.marine > 0.5 || v.lake > 0.5)
        || !vertices.iter().any(|v| v.marine <= 0.5 && v.lake <= 0.5)
    {
        return;
    }
    // Compressed adjacency. Interior edges occur twice in the incident triangles.
    let mut offsets = vec![0; vertices.len() + 1];
    for &index in triangles {
        offsets[index as usize + 1] += 2;
    }
    for index in 1..offsets.len() {
        offsets[index] += offsets[index - 1];
    }
    let mut adjacent = vec![0; offsets[vertices.len()]];
    let mut cursors = offsets[..vertices.len()].to_vec();
    for triangle in triangles.chunks_exact(3) {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]].map(|v| v as usize);
        for (vertex, neighbors) in [(a, [b, c]), (b, [c, a]), (c, [a, b])] {
            let start = cursors[vertex];
            adjacent[start..start + 2].copy_from_slice(&neighbors);
            cursors[vertex] += 2;
        }
    }
    let neighbors = |index: usize| &adjacent[offsets[index]..offsets[index + 1]];

    let mut queue: Vec<usize> = vertices
        .iter()
        .enumerate()
        .filter_map(|(i, v)| (v.marine > 0.5 && v.bed_m < 0.0).then_some(i))
        .collect();
    let mut head = 0;
    while head < queue.len() {
        for &neighbor in neighbors(queue[head]) {
            let vertex = &mut vertices[neighbor];
            if vertex.bed_m < 0.0 && vertex.marine <= 0.5 && vertex.lake <= 0.5 {
                vertex.marine = 1.0;
                queue.push(neighbor);
            }
        }
        head += 1;
    }

    // Evaluate each dry shore against the flooded masks before promoting any other shore vertex.
    queue.clear();
    queue.extend(vertices.iter().enumerate().filter_map(|(index, vertex)| {
        if vertex.bed_m < 0.0 || vertex.marine > 0.5 {
            return None;
        }
        let mut touches_marine = false;
        for &neighbor in neighbors(index) {
            let candidate = &vertices[neighbor];
            if candidate.marine <= 0.5 && candidate.bed_m < 0.0 {
                return None;
            }
            touches_marine |= candidate.marine > 0.5;
        }
        touches_marine.then_some(index)
    }));
    for &index in &queue {
        vertices[index].marine = 1.0;
    }

    let touches_fade = |vertices: &[AtlasDisplayVertex], index| {
        neighbors(index).iter().any(|&i| {
            let mask = vertices[i].lake;
            mask > 0.0 && mask < FULL_LAKE
        })
    };
    queue.clear();
    queue.extend(
        vertices
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (v.lake >= FULL_LAKE && v.bed_m < v.lake_surface_m).then_some(i)),
    );
    let mut head = 0;
    for _ in 0..4 {
        let end = queue.len();
        if head == end {
            break;
        }
        while head < end {
            let parent = queue[head];
            let level = vertices[parent].lake_surface_m;
            for &index in neighbors(parent) {
                let vertex = &vertices[index];
                if vertex.lake == 0.0
                    && vertex.marine <= 0.5
                    && vertex.bed_m < level
                    && !touches_fade(vertices, index)
                {
                    vertices[index].lake = 1.0;
                    vertices[index].lake_surface_m = level;
                    queue.push(index);
                }
            }
            head += 1;
        }
    }

    let promotions: Vec<_> = vertices
        .iter()
        .enumerate()
        .filter_map(|(index, vertex)| {
            if vertex.lake > 0.0 || vertex.marine > 0.5 || touches_fade(vertices, index) {
                return None;
            }
            let neighbors = neighbors(index);
            let level = neighbors
                .iter()
                .map(|&i| &vertices[i])
                .filter(|v| v.lake > 0.5 && vertex.bed_m >= v.lake_surface_m)
                .map(|v| v.lake_surface_m)
                .find(|&level| {
                    neighbors
                        .iter()
                        .all(|&i| vertices[i].lake > 0.5 || vertices[i].bed_m >= level)
                })?;
            Some((index, level))
        })
        .collect();
    for (index, level) in promotions {
        vertices[index].lake = 1.0;
        vertices[index].lake_surface_m = level;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::natural::atlas_micro_detail::{blocked_edge_mask, spillway_mask};

    #[test]
    fn spillway_and_marine_masks_preserve_their_shore_boundaries() {
        let mask = |weights| spillway_mask(weights, 0.0, false);
        assert_eq!(mask([1.0, 0.0]), 1.0);
        assert_eq!(mask([0.0, 1.0]), 0.0);
        assert!(mask([0.49, 0.51]) < 0.5 && mask([0.51, 0.49]) > 0.5);
        assert_eq!(
            (
                spillway_mask([1.0, 0.0], 0.55, true),
                spillway_mask([0.5, 0.5], 0.55, true),
                blocked_edge_mask(0.0, 0.55),
                blocked_edge_mask(0.30, -0.55),
            ),
            (1.0, 0.0, 0.0, 1.0),
        );

        let mut vertices = [
            (-40.0, 1.0),
            (-30.0, 0.0),
            (5.0, 0.0),
            (12.0, 0.0),
            (-20.0, 0.0),
            (6.0, 0.0),
        ]
        .map(|(bed_m, marine)| AtlasDisplayVertex {
            bed_m,
            marine,
            ..AtlasDisplayVertex::default()
        });
        repair_water_masks(&mut vertices, &[0, 1, 2, 1, 2, 3, 2, 3, 4, 0, 1, 5]);
        assert_eq!(vertices[1].marine, 1.0, "the bay connects to a marine seed");
        assert_eq!(
            vertices[5].marine, 1.0,
            "the normal dry shore uses the bed contour"
        );
        assert_eq!(
            vertices[4].marine, 0.0,
            "the depression is behind a dry ridge"
        );
    }
}
