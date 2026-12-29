use super::{Action, Clip, GraphSource};
use crate::foundation::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// All indices into the immutable graph use authoring order. Only the lookup
/// tables are sorted, so an Event can index the original Notify and its payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionPlan {
    pub(super) names: BTreeMap<String, usize>,
    pub(super) bindings: Vec<Binding>,
    pub(super) tracks: Vec<Vec<Key>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Binding {
    pub slot: usize,
    pub clip: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
    pub blocks: Vec<usize>,
    pub sections: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Segment {
    pub clip: usize,
    /// Playback seconds from the start of this segment to the end of the action.
    pub remaining: f64,
}

impl Binding {
    pub fn clip_at(&self, index: usize) -> usize {
        if index == 0 {
            self.clip
        } else {
            self.segments[index - 1].clip
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Key {
    pub time: f32,
    pub kind: Kind,
}

// At a shared boundary, exit before entering the next window in either direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Kind {
    End(usize),
    Point(usize),
    Marker(usize),
    Begin(usize),
}

fn names<'a>(kind: &str, items: impl Iterator<Item = &'a str>) -> Result<BTreeMap<String, usize>> {
    let mut indices = BTreeMap::new();
    for (i, name) in items.enumerate() {
        if name.trim().is_empty() || indices.insert(name.to_owned(), i).is_some() {
            return Err(Error(format!("empty or duplicate {kind} name '{name}'")));
        }
    }
    Ok(indices)
}

fn track(source: &GraphSource, clip: &Clip) -> Result<Vec<Key>> {
    let duration = clip.end - clip.start;
    if !duration.is_finite() || duration <= 0. || clip.start < 0. || !clip.speed.is_finite() {
        return Err(Error(format!(
            "invalid range or speed for clip '{}'",
            clip.name
        )));
    }
    let mut keys = Vec::with_capacity(clip.markers.len() + clip.events.len());
    for (i, marker) in clip.markers.iter().enumerate() {
        if marker.name.trim().is_empty() || !(0.0..=duration).contains(&marker.time) {
            return Err(Error(format!("clip '{}': invalid marker {i}", clip.name)));
        }
        keys.push(Key {
            time: marker.time,
            kind: Kind::Marker(i),
        });
    }
    for (i, notify) in clip.events.iter().enumerate() {
        if notify.name.trim().is_empty() || !(0.0..=duration).contains(&notify.time) {
            return Err(Error(format!("clip '{}': invalid notify {i}", clip.name)));
        }
        if let Some(socket) = &notify.socket
            && !source.sockets.iter().any(|s| s.name == *socket)
        {
            return Err(Error(format!(
                "clip '{}': notify {i} references unknown socket '{socket}'",
                clip.name
            )));
        }
        let kind = if let Some(end) = notify.end {
            if !(notify.time < end && end <= duration) {
                return Err(Error(format!(
                    "clip '{}': invalid end of notify {i}",
                    clip.name
                )));
            }
            keys.push(Key {
                time: end,
                kind: Kind::End(i),
            });
            Kind::Begin(i)
        } else {
            Kind::Point(i)
        };
        keys.push(Key {
            time: notify.time,
            kind,
        });
    }
    keys.sort_unstable_by(|a, b| a.time.total_cmp(&b.time).then(a.kind.cmp(&b.kind)));
    Ok(keys)
}

fn validate_windows(windows: &[[f32; 2]], clip: &Clip) -> Result<()> {
    for &[start, end] in windows {
        if !(0. <= start && start < end && end <= clip.end - clip.start) {
            return Err(Error(format!(
                "invalid cancel window [{start}, {end}) for clip '{}'",
                clip.name
            )));
        }
    }
    Ok(())
}

fn bind(
    source: &GraphSource,
    action: &Action,
    clips: &BTreeMap<String, usize>,
    slots: &BTreeMap<String, usize>,
) -> Result<Binding> {
    let error = |message: &str| Error(format!("action '{}': {message}", action.name));
    let slot_index = |name: &str| {
        slots
            .get(name)
            .copied()
            .ok_or_else(|| error(&format!("unknown slot '{name}'")))
    };
    let slot = slot_index(&action.slot)?;
    let clip = *clips
        .get(&action.clip)
        .ok_or_else(|| error(&format!("unknown clip '{}'", action.clip)))?;
    let def = &source.clips[clip];
    let duration = def.end - def.start;
    if [action.fade_in, action.fade_out]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.)
    {
        return Err(error("fade times must be finite and non-negative"));
    }
    validate_windows(&action.cancel, def).map_err(|e| error(&e.0))?;
    let mut blocks = Vec::with_capacity(action.blocks.len());
    for name in &action.blocks {
        let blocked = slot_index(name)?;
        if blocked == slot || blocks.contains(&blocked) {
            return Err(error(&format!("self or duplicate block '{name}'")));
        }
        blocks.push(blocked);
    }
    // A jump addresses first-clip sections and named segments in the same
    // namespace. Old single-clip actions reserve no extra names.
    let targets = action
        .sections
        .iter()
        .map(|s| s.name.as_str())
        .chain((!action.segments.is_empty()).then_some(action.clip.as_str()))
        .chain(action.segments.iter().map(|s| s.name.as_str()));
    names("section or segment", targets).map_err(|e| error(&e.0))?;
    let mut segments = Vec::with_capacity(action.segments.len());
    if !action.segments.is_empty() && def.speed == 0. {
        return Err(error("first segment has zero speed"));
    }
    let mut remaining = 0.;
    for segment in action.segments.iter().rev() {
        let &index = clips.get(&segment.clip).ok_or_else(|| {
            error(&format!(
                "segment '{}' references unknown clip '{}'",
                segment.name, segment.clip
            ))
        })?;
        let clip = &source.clips[index];
        if !segment.blend.is_finite() || segment.blend < 0. {
            return Err(error(&format!(
                "invalid blend in segment '{}'",
                segment.name
            )));
        }
        if clip.speed == 0. {
            return Err(error(&format!("segment '{}' has zero speed", segment.name)));
        }
        validate_windows(&segment.cancel, clip)
            .map_err(|e| error(&format!("segment '{}': {e}", segment.name)))?;
        remaining += super::duration(clip) / f64::from(clip.speed.abs());
        segments.push(Segment {
            clip: index,
            remaining,
        });
    }
    segments.reverse();
    let mut sections: Vec<_> = (0..action.sections.len()).collect();
    let time = |i: usize| action.sections[i].time;
    sections.sort_unstable_by(|&a, &b| time(a).total_cmp(&time(b)));
    for (i, &index) in sections.iter().enumerate() {
        if !(0.0..=duration).contains(&time(index))
            || (i > 0 && time(index) == time(sections[i - 1]))
        {
            return Err(error(&format!(
                "invalid or ambiguous section '{}'",
                action.sections[index].name
            )));
        }
    }
    Ok(Binding {
        slot,
        clip,
        segments,
        blocks,
        sections,
    })
}

pub fn compile_actions(source: &GraphSource) -> Result<ActionPlan> {
    let clips = names("clip", source.clips.iter().map(|c| c.name.as_str()))?;
    let slots = names("slot", source.slots.iter().map(|s| s.name.as_str()))?;
    Ok(ActionPlan {
        names: names("action", source.actions.iter().map(|a| a.name.as_str()))?,
        tracks: source
            .clips
            .iter()
            .map(|c| track(source, c))
            .collect::<Result<_>>()?,
        bindings: source
            .actions
            .iter()
            .map(|a| bind(source, a, &clips, &slots))
            .collect::<Result<_>>()?,
    })
}
