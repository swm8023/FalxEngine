//! Blend clocks use the dominant clip's speed. Match named segments in
//! relative seconds, preserving the cycle number when the leader changes.
use super::*;
use std::cmp::Ordering;

pub(super) fn duration(clip: &Clip) -> f64 {
    f64::from(clip.end - clip.start)
}

pub(super) fn start_time(clip: &Clip) -> f64 {
    if clip.speed < 0. { duration(clip) } else { 0. }
}

pub(super) fn local_time(clip: &Clip, t: f64) -> f64 {
    if clip.looping {
        let phase = t.rem_euclid(duration(clip));
        // At a seam own the frame that is about to play, as the timeline does.
        if clip.speed < 0. && phase == 0. {
            duration(clip)
        } else {
            phase
        }
    } else {
        t.clamp(0., duration(clip))
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let rem = a % b;
        a = b;
        b = rem;
    }
    a
}

// The first marker in time may be a different foot in each looping clip, and
// multi-step cycles may repeat marker names (e.g. ["L", "R", "L", "R"]). Pick
// the earliest index of the lexicographically minimal cyclic rotation so
// compatible clips align canonically across seams.
pub(super) fn origin(clip: &Clip) -> Result<usize> {
    let markers = &clip.markers;
    let length = duration(clip);
    for (i, marker) in markers.iter().enumerate() {
        if marker.name.trim().is_empty()
            || !marker.time.is_finite()
            || marker.time < 0.
            || f64::from(marker.time) > length
            || (i > 0 && marker.time <= markers[i - 1].time)
            || (clip.looping && markers[0].time == 0. && f64::from(marker.time) == length)
        {
            return Err(Error(format!(
                "ambiguous or unordered sync marker '{}' in clip '{}'",
                marker.name, clip.name
            )));
        }
    }
    if !clip.looping || markers.len() <= 1 {
        return Ok(0);
    }
    // Duval/Booth two-pointer minimal cyclic rotation in O(n).
    let n = markers.len();
    let (mut i, mut j, mut k) = (0usize, 1usize, 0usize);
    while i < n && j < n && k < n {
        match markers[(i + k) % n].name.cmp(&markers[(j + k) % n].name) {
            Ordering::Equal => k += 1,
            Ordering::Greater => {
                i += k + 1;
                if i == j {
                    i += 1;
                }
                k = 0;
            }
            Ordering::Less => {
                j += k + 1;
                if i == j {
                    j += 1;
                }
                k = 0;
            }
        }
    }
    Ok(i.min(j))
}

pub(super) fn compatible(a: &Clip, b: &Clip, oa: usize, ob: usize) -> bool {
    if a.markers.is_empty() || b.markers.is_empty() {
        return true;
    }
    if a.looping != b.looping {
        return false;
    }
    let na = a.markers.len();
    let nb = b.markers.len();
    if !a.looping {
        return na == nb
            && (0..na).all(|k| {
                let x = &a.markers[k];
                let y = &b.markers[k];
                x.name == y.name
                    && (x.time == 0.) == (y.time == 0.)
                    && (f64::from(x.time) == duration(a)) == (f64::from(y.time) == duration(b))
            });
    }
    // Fine and Wilf periodicity bound: two periodic sequences of lengths na and nb
    // agree for all indices iff they agree on the first na + nb - gcd(na, nb) elements.
    let bound = na + nb - gcd(na, nb);
    (0..bound).all(|k| a.markers[(oa + k) % na].name == b.markers[(ob + k) % nb].name)
}

pub(super) fn check_group(
    clips: &[Clip],
    origins: &[usize],
    members: impl Iterator<Item = usize>,
) -> Result<()> {
    let mut marked = members.filter(|&i| !clips[i].markers.is_empty());
    let Some(reference) = marked.next() else {
        return Ok(());
    };
    let a = &clips[reference];
    for i in marked {
        let b = &clips[i];
        if !compatible(a, b, origins[reference], origins[i]) {
            return Err(Error(format!(
                "incompatible sync markers in '{}' and '{}'",
                a.name, b.name
            )));
        }
    }
    Ok(())
}

fn segment_length(clip: &Clip, index: usize) -> f64 {
    let next = clip.markers.get(index + 1).map_or_else(
        || duration(clip) + f64::from(clip.markers[0].time),
        |m| f64::from(m.time),
    );
    next - f64::from(clip.markers[index].time)
}

fn one_shot_segment(clip: &Clip, next: usize) -> (f64, f64) {
    let left = if next == 0 {
        0.
    } else {
        f64::from(clip.markers[next - 1].time)
    };
    let right = clip
        .markers
        .get(next)
        .map_or_else(|| duration(clip), |m| f64::from(m.time));
    (left, right)
}

impl Program {
    pub(crate) fn sync_time(&self, from: usize, to: usize, time: f64) -> f64 {
        if from == to {
            return time;
        }
        let a = &self.source.clips[from];
        let b = &self.source.clips[to];
        let local = local_time(a, time);
        // Unmarked or marker-incompatible clips explicitly fall back to
        // normalized phase instead of inferring a bogus correspondence.
        if a.markers.is_empty()
            || b.markers.is_empty()
            || !compatible(a, b, self.marker_origins[from], self.marker_origins[to])
        {
            let t = if b.looping { time } else { local };
            return t / duration(a) * duration(b);
        }
        let next = a.markers.partition_point(|m| f64::from(m.time) <= local);
        if !a.looping {
            if local >= duration(a) {
                return duration(b);
            }
            let (start, end) = one_shot_segment(a, next);
            let (left, right) = one_shot_segment(b, next);
            return left + (local - start) / (end - start) * (right - left);
        }

        let na = a.markers.len();
        let nb = b.markers.len();
        let oa = self.marker_origins[from];
        let ob = self.marker_origins[to];
        let i = (next + na - 1) % na;
        let mut offset = local - f64::from(a.markers[i].time);
        let mut cycle_a = ((time - local) / duration(a)).round() as i64;
        if next == 0 {
            offset += duration(a);
            cycle_a -= 1;
        }
        // Express the active marker step relative to the canonical origin so
        // repeated/multi-step cyclic sequences (e.g. 4-step vs 2-step or rotated)
        // map occurrence indices continuously across cycles.
        let origin_cycle_a = cycle_a - i64::from(i < oa);
        let rel_a = ((i + na - oa) % na) as i64;
        let step_index = origin_cycle_a * (na as i64) + rel_a;
        let origin_cycle_b = step_index.div_euclid(nb as i64);
        let rel_b = step_index.rem_euclid(nb as i64) as usize;
        let j = (ob + rel_b) % nb;
        let cycle_b = origin_cycle_b + i64::from(j < ob);
        (cycle_b as f64) * duration(b)
            + f64::from(b.markers[j].time)
            + offset / segment_length(a, i) * segment_length(b, j)
    }
}
