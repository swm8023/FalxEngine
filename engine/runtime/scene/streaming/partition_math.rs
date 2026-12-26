//! Pure spatial partitioning math shared by offline `falx-build` and runtime streaming:
//! numeric distance bucket selection, sparse cell coordinates, and tightened load/unload ranges.

use crate::fileloader::world_format::{SpatialAxes, StreamingBucketConfig};

/// Selects the smallest numeric distance bucket whose `max_range >= entity_max_range`.
/// Clamps to the largest bucket when `entity_max_range` exceeds all configured buckets.
pub fn select_bucket_index(buckets: &[StreamingBucketConfig], entity_max_range: f32) -> usize {
    if buckets.is_empty() {
        return 0;
    }
    let range = if entity_max_range.is_finite() {
        entity_max_range.max(0.0)
    } else {
        f32::MAX
    };
    for (idx, b) in buckets.iter().enumerate() {
        if range <= b.max_range {
            return idx;
        }
    }
    buckets.len() - 1
}

/// Maps a world position to its sparse grid coordinate inside a distance bucket.
pub fn cell_coord_for_position(pos: [f32; 3], cell_size: f32, axes: SpatialAxes) -> [i32; 3] {
    let inv = if cell_size.is_finite() && cell_size > 0.0 {
        1.0 / cell_size
    } else {
        1.0
    };
    let cx = (pos[0] * inv).floor() as i32;
    let cy = match axes {
        SpatialAxes::Xz => 0,
        SpatialAxes::Xyz => (pos[1] * inv).floor() as i32,
    };
    let cz = (pos[2] * inv).floor() as i32;
    [cx, cy, cz]
}

/// Tightens a box's streaming boundary to the actual maximum entity visibility range inside it,
/// clamped by the bucket ceiling plus preload margin and hysteresis.
pub fn tightened_ranges(bucket: &StreamingBucketConfig, actual_max_entity_range: f32) -> (f32, f32) {
    let clamped = actual_max_entity_range.max(0.0).min(bucket.max_range);
    let load_range = clamped + bucket.preload_margin;
    let unload_range = load_range + bucket.hysteresis;
    (load_range, unload_range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_distance_bucket_selection_and_tightened_ranges() {
        let buckets = StreamingBucketConfig::default_buckets();
        assert_eq!(buckets.len(), 5);
        assert_eq!(buckets[select_bucket_index(&buckets, 64.0)].max_range, 64.0);
        assert_eq!(buckets[select_bucket_index(&buckets, 45.0)].max_range, 64.0);
        assert_eq!(
            buckets[select_bucket_index(&buckets, 200.0)].max_range,
            256.0
        );
        assert_eq!(
            buckets[select_bucket_index(&buckets, 800.0)].max_range,
            1024.0
        );
        assert_eq!(
            buckets[select_bucket_index(&buckets, 2500.0)].max_range,
            1024.0
        );

        let b256 = buckets[2];
        let (load, unload) = tightened_ranges(&b256, 200.0);
        assert_eq!(load, 232.0);
        assert_eq!(unload, 264.0);

        assert_eq!(
            cell_coord_for_position([-10.0, 500.0, 130.0], 64.0, SpatialAxes::Xz),
            [-1, 0, 2]
        );
        assert_eq!(
            cell_coord_for_position([-10.0, 128.0, 130.0], 64.0, SpatialAxes::Xyz),
            [-1, 2, 2]
        );
    }
}
