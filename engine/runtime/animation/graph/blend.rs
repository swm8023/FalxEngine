use super::compile::{Names, resolve};
use super::*;
use arrayvec::ArrayVec;

pub(crate) type Position = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Point {
    pub(crate) clip: usize,
    pub(crate) position: Position,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Pose {
    /// Direct index of the concrete pose. All alias links are folded at Cook.
    Shared(usize),
    Clip(usize),
    Select {
        parameter: usize,
        off: usize,
        on: usize,
        #[serde(default)]
        blend: f32,
    },
    Line {
        x: usize,
        points: Vec<Point>,
    },
    Plane {
        x: usize,
        y: usize,
        points: Vec<Point>,
        triangles: Vec<[usize; 3]>,
        hull: Vec<[usize; 2]>,
    },
}

// A triangle needs at most three source samples. Merge repeated clips before
// selecting the event owner, even when two vertices refer to the same clip.
#[derive(Default)]
pub(super) struct Weights(pub(super) ArrayVec<(usize, f64), 3>);

impl Weights {
    fn add(&mut self, clip: usize, weight: f64) {
        if weight > 0. {
            if let Some((_, w)) = self.0.iter_mut().find(|(i, _)| *i == clip) {
                *w += weight;
            } else {
                self.0.push((clip, weight));
            }
        }
    }

    fn single(clip: usize) -> Self {
        let mut weights = Self::default();
        weights.add(clip, 1.);
        weights
    }

    fn between(a: Point, b: Point, t: f64) -> Self {
        let mut weights = Self::default();
        weights.add(a.clip, 1. - t);
        weights.add(b.clip, t);
        weights
    }

    pub(super) fn leader(&self, previous: Option<usize>) -> usize {
        let mut best = self.0[0];
        for &(clip, weight) in &self.0[1..] {
            if weight > best.1 || (weight == best.1 && Some(clip) == previous) {
                best = (clip, weight);
            }
        }
        best.0
    }
}

impl Pose {
    pub(super) fn compile(
        pose: &SourcePose,
        source: &GraphSource,
        clips: &Names,
        parameters: &Names,
        origins: &[usize],
        shared: &Names,
    ) -> Result<Self> {
        let clip = |name: &str| resolve(clips, "clip", name);
        let axis = |name: &str| {
            let id = resolve(parameters, "parameter", name)?;
            if !matches!(source.parameters[id].default, Value::Float(_)) {
                return Err(Error(format!("blend axis '{name}' must be a float")));
            }
            Ok(id)
        };
        let points = |samples: &[BlendPoint], plane: bool| {
            let mut points = Vec::with_capacity(samples.len());
            for sample in samples {
                ensure(
                    sample.x.is_finite() && sample.y.is_finite(),
                    "invalid blend position",
                )?;
                points.push(Point {
                    clip: clip(&sample.clip)?,
                    position: [sample.x.into(), if plane { sample.y.into() } else { 0. }],
                });
            }
            // Inputs are finite. Ordinary comparison makes -0 and +0 equal.
            points.sort_unstable_by(|a, b| a.position.partial_cmp(&b.position).unwrap());
            ensure(
                !points.windows(2).any(|p| p[0].position == p[1].position),
                "duplicate blend position",
            )?;
            sync::check_group(&source.clips, origins, points.iter().map(|p| p.clip))?;
            Ok::<_, Error>(points)
        };
        Ok(match pose {
            SourcePose::Reference { name } => Self::Shared(resolve(shared, "pose", name)?),
            SourcePose::Clip { clip: name } => Self::Clip(clip(name)?),
            SourcePose::Select {
                parameter,
                off,
                on,
                blend,
            } => {
                let id = resolve(parameters, "parameter", parameter)?;
                if !matches!(source.parameters[id].default, Value::Bool(_)) {
                    return Err(Error(format!(
                        "select parameter '{parameter}' must be a bool"
                    )));
                }
                ensure(
                    blend.is_finite() && *blend >= 0.,
                    "select blend duration must be finite and non-negative",
                )?;
                Self::Select {
                    parameter: id,
                    off: clip(off)?,
                    on: clip(on)?,
                    blend: *blend,
                }
            }
            SourcePose::Blend1d { x, samples } => {
                ensure(samples.len() >= 2, "1D blend needs at least two points")?;
                Self::Line {
                    x: axis(x)?,
                    points: points(samples, false)?,
                }
            }
            SourcePose::Blend2d { x, y, samples } => {
                ensure(x != y, "2D blend needs two different parameters")?;
                let points = points(samples, true)?;
                let mut triangles = vec![];
                let mut hull = vec![];
                triangulate(&points, &mut triangles, &mut hull);
                ensure(
                    !triangles.is_empty(),
                    "2D blend needs three non-collinear points",
                )?;
                Self::Plane {
                    x: axis(x)?,
                    y: axis(y)?,
                    points,
                    triangles,
                    hull,
                }
            }
        })
    }

    pub(super) fn triangles(&self) -> Vec<[Position; 3]> {
        let Self::Plane {
            points, triangles, ..
        } = self
        else {
            return Vec::new();
        };
        triangles
            .iter()
            .map(|face| face.map(|i| points[i].position))
            .collect()
    }

    pub(super) fn weights(&self, values: &[Value]) -> Weights {
        let axis = |id: usize| match values[id] {
            Value::Float(v) => f64::from(v),
            _ => unreachable!("compiled blend axis"),
        };
        match self {
            Self::Shared(_) => unreachable!("Program::pose resolves shared poses"),
            Self::Clip(clip) => Weights::single(*clip),
            Self::Select {
                parameter, off, on, ..
            } => Weights::single(if values[*parameter] == Value::Bool(true) {
                *on
            } else {
                *off
            }),
            Self::Line { x, points } => {
                let x = axis(*x);
                let next = points.partition_point(|p| p.position[0] <= x);
                if next == 0 {
                    return Weights::single(points[0].clip);
                }
                let a = points[next - 1];
                let Some(&b) = points.get(next) else {
                    return Weights::single(a.clip);
                };
                Weights::between(a, b, (x - a.position[0]) / (b.position[0] - a.position[0]))
            }
            Self::Plane {
                x,
                y,
                points,
                triangles,
                hull,
            } => plane_weights([axis(*x), axis(*y)], points, triangles, hull),
        }
    }

    /// Evaluate normalized `(clip_index, weight)` samples for AimOffset or pose queries.
    #[allow(dead_code)]
    pub(crate) fn sample_weights(&self, values: &[Value]) -> ArrayVec<(usize, f32), 3> {
        let weights = self.weights(values);
        let mut out = ArrayVec::new();
        for (clip, weight) in weights.0 {
            let weight = weight as f32;
            if weight > 0. {
                out.push((clip, weight));
            }
        }
        out
    }
}

fn orient(a: Position, b: Position, c: Position) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

// Sweep points in lexicographic order. Every edge removed from the upper
// or lower convex chain bounds one new triangle. Keep collinear vertices on
// the chains so they remain distinct samples when interpolating at the edge.
fn triangulate(points: &[Point], triangles: &mut Vec<[usize; 3]>, hull: &mut Vec<[usize; 2]>) {
    for winding in [1., -1.] {
        let mut chain: Vec<usize> = Vec::new();
        for (i, point) in points.iter().enumerate() {
            while chain.len() >= 2 {
                let a = chain[chain.len() - 2];
                let b = chain[chain.len() - 1];
                if winding * orient(points[a].position, points[b].position, point.position) >= 0. {
                    break;
                }
                triangles.push([a, b, i]);
                chain.pop();
            }
            chain.push(i);
        }
        hull.extend(chain.windows(2).map(|p| [p[0], p[1]]));
    }
    if triangles.len() > 1 {
        legalize_edges(points, triangles);
    }
}

// For counterclockwise abc, a positive determinant puts d inside its
// circumcircle. Translate by d to avoid subtracting large world coordinates
// after squaring. Keep the sorted sweep's diagonal on (near-)circular ties.
fn in_circle(a: Position, b: Position, c: Position, d: Position) -> bool {
    let [a, b, c] = [a, b, c].map(|[x, y]| [x - d[0], y - d[1]]);
    let mut det = 0.;
    let mut scale = 0.;
    for [[x, y], [u, v], [s, t]] in [[a, b, c], [b, c, a], [c, a, b]] {
        let length_sq = x * x + y * y;
        det += length_sq * (u * t - v * s);
        scale += length_sq * ((u * t).abs() + (v * s).abs());
    }
    det > 32. * f64::EPSILON * scale
}

// The sweep covers the hull but can connect a forward sample to a backward
// one across the entire domain. Flip interior edges to the local Delaunay
// triangulation once at compile time. Directed edges locate adjacent faces
// and their opposite vertices. Hull edges never have an opposite face.
fn legalize_edges(points: &[Point], triangles: &mut [[usize; 3]]) {
    type Adjacency = BTreeMap<[usize; 2], (usize, usize)>;
    fn register(
        adjacent: &mut Adjacency,
        pending: &mut Vec<[usize; 2]>,
        face: usize,
        [a, b, c]: [usize; 3],
    ) {
        for [i, j, opposite] in [[a, b, c], [b, c, a], [c, a, b]] {
            adjacent.insert([i, j], (opposite, face));
            if adjacent.contains_key(&[j, i]) {
                pending.push([i, j]);
            }
        }
    }

    let p = |i: usize| points[i].position;
    let mut adjacent = Adjacency::new();
    let mut pending = Vec::new();
    for (face, &[a, b, c]) in triangles.iter().enumerate() {
        let ccw = if orient(p(a), p(b), p(c)) > 0. {
            [a, b, c]
        } else {
            [b, a, c]
        };
        register(&mut adjacent, &mut pending, face, ccw);
    }
    while let Some([a, b]) = pending.pop() {
        let (Some(&(c, i)), Some(&(d, j))) = (adjacent.get(&[a, b]), adjacent.get(&[b, a])) else {
            continue; // This pair was already flipped.
        };
        if !in_circle(p(a), p(b), p(c), p(d))
            || orient(p(c), p(d), p(b)) <= 0.
            || orient(p(d), p(c), p(a)) <= 0.
        {
            continue;
        }
        adjacent.remove(&[a, b]);
        adjacent.remove(&[b, a]);
        triangles[i] = [c, d, b];
        triangles[j] = [d, c, a];
        register(&mut adjacent, &mut pending, i, triangles[i]);
        register(&mut adjacent, &mut pending, j, triangles[j]);
    }
}

fn plane_weights(
    p: Position,
    points: &[Point],
    triangles: &[[usize; 3]],
    hull: &[[usize; 2]],
) -> Weights {
    for &[i, j, k] in triangles {
        let [a, b, c] = [points[i].position, points[j].position, points[k].position];
        let area = orient(a, b, c);
        let u = orient(b, c, p) / area;
        let v = orient(c, a, p) / area;
        let w = orient(a, b, p) / area;
        if u >= 0. && v >= 0. && w >= 0. {
            let mut weights = Weights::default();
            weights.add(points[i].clip, u);
            weights.add(points[j].clip, v);
            weights.add(points[k].clip, w);
            return weights;
        }
    }

    // Outside the convex hull, project onto the nearest boundary segment.
    let mut nearest = f64::INFINITY;
    let mut weights = Weights::default();
    for &[i, j] in hull {
        let a = points[i].position;
        let b = points[j].position;
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let (x, y) = (p[0] - a[0], p[1] - a[1]);
        let t = ((x * dx + y * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        let distance = (x - t * dx).powi(2) + (y - t * dy).powi(2);
        if distance < nearest {
            nearest = distance;
            weights = Weights::between(points[i], points[j], t);
        }
    }
    weights
}
