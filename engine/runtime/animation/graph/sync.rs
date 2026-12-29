//! Blend clocks use the dominant clip's speed. Match named segments in
//! relative seconds, preserving the cycle number when the leader changes.
use super::*;
use std::collections::BTreeSet;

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

// The first marker in time may be a different foot in each looping clip.
// A canonical named origin lets playback use indices, including over the seam.
pub(super) fn origin(clip: &Clip) -> Result<usize> {
    let markers = &clip.markers;
    let mut names = BTreeSet::new();
    let mut first = 0;
    for (i, marker) in markers.iter().enumerate() {
        if !names.insert(&marker.name)
            || (i > 0 && marker.time <= markers[i - 1].time)
            || (clip.looping && markers[0].time == 0. && f64::from(marker.time) == duration(clip))
        {
            return Err(Error(format!(
                "ambiguous or unordered sync marker '{}' in clip '{}'",
                marker.name, clip.name
            )));
        }
        if clip.looping && marker.name < markers[first].name {
            first = i;
        }
    }
    Ok(first)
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
    let n = a.markers.len();
    for i in marked {
        let b = &clips[i];
        if b.looping != a.looping
            || n != b.markers.len()
            || (0..n).any(|k| {
                let x = &a.markers[(origins[reference] + k) % n];
                let y = &b.markers[(origins[i] + k) % n];
                x.name != y.name
                    || (!a.looping
                        && ((x.time == 0.) != (y.time == 0.)
                            || (f64::from(x.time) == duration(a))
                                != (f64::from(y.time) == duration(b))))
            })
        {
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
    pub(super) fn sync_time(&self, from: usize, to: usize, time: f64) -> f64 {
        if from == to {
            return time;
        }
        let a = &self.source.clips[from];
        let b = &self.source.clips[to];
        let local = local_time(a, time);
        // A clip without markers (typically idle) explicitly falls back to
        // normalized phase. Never infer a partial correspondence by index.
        if a.markers.is_empty() || b.markers.is_empty() {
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

        let n = a.markers.len();
        let i = (next + n - 1) % n;
        let j = (i + n - self.marker_origins[from] + self.marker_origins[to]) % n;
        let mut offset = local - f64::from(a.markers[i].time);
        let mut cycle = ((time - local) / duration(a)).round();
        if next == 0 {
            offset += duration(a);
            cycle -= 1.;
        }
        // Convert the preceding marker's cycle to the common origin and back.
        if i < self.marker_origins[from] {
            cycle -= 1.;
        }
        if j < self.marker_origins[to] {
            cycle += 1.;
        }
        cycle * duration(b)
            + f64::from(b.markers[j].time)
            + offset / segment_length(a, i) * segment_length(b, j)
    }
}
