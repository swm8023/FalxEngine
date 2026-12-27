//! A local-space BVH shared by Level and Cell selection. Only conservative
//! bounds live in the tree. The caller owns the exact range and hysteresis test.
use crate::fileloader::world_format::SpatialAxes;
use crate::foundation::math::Vec3;

#[derive(Clone, Copy)]
pub(super) struct Bounds<T> {
    pub id: T,
    pub min: Vec3,
    pub max: Vec3,
    pub range: f32,
}

#[derive(Clone, Debug)]
struct Branch {
    min: Vec3,
    max: Vec3,
    range: f32,
    first: usize,
    len: usize,
    next: usize,
}

/// Depth-first storage lets a query skip a whole branch without a stack.
#[derive(Clone, Debug)]
pub(super) struct SpatialIndex<T> {
    branches: Vec<Branch>,
    ids: Vec<T>,
}

impl<T> Default for SpatialIndex<T> {
    fn default() -> Self {
        Self {
            branches: Vec::new(),
            ids: Vec::new(),
        }
    }
}

impl<T: Copy> SpatialIndex<T> {
    pub fn all(&self) -> &[T] {
        &self.ids
    }

    pub fn rebuild(&mut self, items: &mut [Bounds<T>], axes: SpatialAxes) {
        self.ids.clear();
        self.branches.clear();
        if !items.is_empty() {
            self.ids.reserve(items.len());
            self.build(items, axes);
        }
    }

    fn build(&mut self, items: &mut [Bounds<T>], axes: SpatialAxes) {
        let mut min = items[0].min;
        let mut max = items[0].max;
        let mut range = items[0].range;
        for item in &items[1..] {
            min = min.min(item.min);
            max = max.max(item.max);
            range = range.max(item.range);
        }
        let index = self.branches.len();
        self.branches.push(Branch {
            min,
            max,
            range,
            first: self.ids.len(),
            len: 0,
            next: 0,
        });
        if items.len() <= 4 {
            self.ids.extend(items.iter().map(|item| item.id));
            self.branches[index].len = items.len();
        } else {
            let size = max - min;
            let axis = if axes == SpatialAxes::Xyz && size.y > size.x.max(size.z) {
                1
            } else if size.x >= size.z {
                0
            } else {
                2
            };
            let middle = items.len() / 2;
            let center = |item: &Bounds<T>| item.min[axis] + item.max[axis];
            items.select_nth_unstable_by(middle, |a, b| center(a).total_cmp(&center(b)));
            let (left, right) = items.split_at_mut(middle);
            self.build(left, axes);
            self.build(right, axes);
        }
        self.branches[index].next = self.branches.len();
    }

    pub fn query(&self, eye: Vec3, scale: f32, axes: SpatialAxes, out: &mut Vec<T>) {
        let mut i = 0;
        while let Some(b) = self.branches.get(i) {
            let margin = b.range * scale * (1. + 4. * f32::EPSILON);
            let delta = (b.min - eye).max(eye - b.max);
            if delta.x > margin
                || delta.z > margin
                || (axes == SpatialAxes::Xyz && delta.y > margin)
            {
                i = b.next;
                continue;
            }
            if b.len > 0 {
                out.extend_from_slice(&self.ids[b.first..b.first + b.len]);
            }
            i += 1;
        }
    }
}
