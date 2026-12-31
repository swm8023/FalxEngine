use super::{Action, Clip, GraphSource};
use crate::animation::binary::{
    MAX_COLLECTION, read_count, read_index, read_str, write_f32_checked, write_f64_checked,
    write_str, write_usize,
};
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer},
    ensure,
};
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

impl ActionPlan {
    pub(in crate::animation) fn encode_binary(&self, w: &mut Writer) -> Result<()> {
        let Self {
            names,
            bindings,
            tracks,
        } = self;
        write_usize(w, names.len())?;
        for (name, &index) in names {
            write_str(w, name)?;
            write_usize(w, index)?;
        }
        write_usize(w, bindings.len())?;
        for binding in bindings {
            let Binding {
                slot,
                clip,
                segments,
                blocks,
                sections,
            } = binding;
            write_usize(w, *slot)?;
            write_usize(w, *clip)?;
            write_usize(w, segments.len())?;
            for segment in segments {
                let Segment { clip, remaining } = segment;
                write_usize(w, *clip)?;
                write_f64_checked(w, *remaining)?;
            }
            write_usize(w, blocks.len())?;
            for &block in blocks {
                write_usize(w, block)?;
            }
            write_usize(w, sections.len())?;
            for &section in sections {
                write_usize(w, section)?;
            }
        }
        write_usize(w, tracks.len())?;
        for track in tracks {
            write_usize(w, track.len())?;
            for key in track {
                let Key { time, kind } = *key;
                write_f32_checked(w, time)?;
                match kind {
                    Kind::End(i) => {
                        w.u8(0);
                        write_usize(w, i)?;
                    }
                    Kind::Point(i) => {
                        w.u8(1);
                        write_usize(w, i)?;
                    }
                    Kind::Marker(i) => {
                        w.u8(2);
                        write_usize(w, i)?;
                    }
                    Kind::Begin(i) => {
                        w.u8(3);
                        write_usize(w, i)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(in crate::animation) fn decode_binary(
        r: &mut Reader<'_>,
        source: &GraphSource,
    ) -> Result<Self> {
        let clip_count = source.clips.len();
        let slot_count = source.slots.len();
        let action_count = source.actions.len();

        let name_count = read_count(r, MAX_COLLECTION, 8, "action names")?;
        ensure(
            name_count == action_count,
            "action plan name count does not match source actions",
        )?;
        let mut names = BTreeMap::new();
        for _ in 0..name_count {
            let name = read_str(r)?;
            let index = read_index(r, action_count, "action")?;
            ensure(
                source.actions[index].name == name,
                "action plan name entry does not match source action",
            )?;
            ensure(
                names.insert(name, index).is_none(),
                "duplicate action name in action plan",
            )?;
        }

        let binding_count = read_count(r, MAX_COLLECTION, 20, "action bindings")?;
        ensure(
            binding_count == action_count,
            "action plan binding count does not match source actions",
        )?;
        let mut bindings = Vec::with_capacity(binding_count);
        for action in &source.actions {
            let slot = read_index(r, slot_count, "action slot")?;
            let clip = read_index(r, clip_count, "action clip")?;
            let segment_count = read_count(r, MAX_COLLECTION, 12, "action segments")?;
            ensure(
                segment_count == action.segments.len(),
                "action plan segment count does not match source action",
            )?;
            let mut segments = Vec::with_capacity(segment_count);
            for _ in 0..segment_count {
                let seg_clip = read_index(r, clip_count, "action segment clip")?;
                let remaining = r.f64()?;
                ensure(remaining >= 0.0, "negative action segment remaining time")?;
                segments.push(Segment {
                    clip: seg_clip,
                    remaining,
                });
            }
            let block_count = read_count(r, MAX_COLLECTION, 4, "action blocks")?;
            ensure(
                block_count == action.blocks.len(),
                "action plan block count does not match source action",
            )?;
            let mut blocks = Vec::with_capacity(block_count);
            for _ in 0..block_count {
                let blocked = read_index(r, slot_count, "action blocked slot")?;
                ensure(
                    blocked != slot && !blocks.contains(&blocked),
                    "self or duplicate blocked slot in action plan",
                )?;
                blocks.push(blocked);
            }
            let section_count = read_count(r, MAX_COLLECTION, 4, "action sections")?;
            ensure(
                section_count == action.sections.len(),
                "action plan section count does not match source action",
            )?;
            let mut seen_sections = vec![false; section_count];
            let mut sections = Vec::with_capacity(section_count);
            for _ in 0..section_count {
                let section = read_index(r, section_count, "action section")?;
                ensure(
                    !seen_sections[section],
                    "duplicate section index in action plan",
                )?;
                seen_sections[section] = true;
                sections.push(section);
            }
            bindings.push(Binding {
                slot,
                clip,
                segments,
                blocks,
                sections,
            });
        }

        let track_count = read_count(r, MAX_COLLECTION, 4, "action tracks")?;
        ensure(
            track_count == clip_count,
            "action plan track count does not match source clips",
        )?;
        let mut tracks = Vec::with_capacity(track_count);
        for clip in &source.clips {
            let key_count = read_count(r, MAX_COLLECTION, 9, "track keys")?;
            let mut keys = Vec::with_capacity(key_count);
            let duration = clip.end - clip.start;
            for _ in 0..key_count {
                let time = r.f32()?;
                ensure(
                    (0.0..=duration).contains(&time),
                    "track key time out of clip range",
                )?;
                let kind = match r.u8()? {
                    0 => Kind::End(read_index(r, clip.events.len(), "track end notify")?),
                    1 => Kind::Point(read_index(r, clip.events.len(), "track point notify")?),
                    2 => Kind::Marker(read_index(r, clip.markers.len(), "track marker")?),
                    3 => Kind::Begin(read_index(r, clip.events.len(), "track begin notify")?),
                    tag => return Err(Error(format!("invalid track key kind {tag}"))),
                };
                keys.push(Key { time, kind });
            }
            tracks.push(keys);
        }

        Ok(Self {
            names,
            bindings,
            tracks,
        })
    }
}

#[cfg(test)]
mod binary_tests {
    use super::*;
    use crate::fileloader::uid::AssetUid;
    use serde_json::json;

    fn sample_source() -> GraphSource {
        let clip_a = AssetUid::deterministic("test", "action_a");
        let clip_b = AssetUid::deterministic("test", "action_b");
        serde_json::from_value(json!({
            "uid": AssetUid::deterministic("test", "action_graph"),
            "clips": [
                {
                    "name": "swing", "asset": clip_a, "end": 1.0,
                    "markers": [{"name": "impact", "time": 0.4}],
                    "events": [{"name": "hit", "time": 0.2, "end": 0.6}]
                },
                {"name": "recover", "asset": clip_b, "end": 0.5, "looping": false}
            ],
            "states": [{"name": "Idle", "pose": {"kind": "clip", "clip": "swing"}}],
            "initial": "Idle",
            "slots": [{"name": "Upper"}, {"name": "Offhand"}],
            "actions": [{
                "name": "Slash", "slot": "Upper", "clip": "swing",
                "sections": [{"name": "windup", "time": 0.0}, {"name": "release", "time": 0.5}],
                "blocks": ["Offhand"],
                "segments": [{"name": "end", "clip": "recover", "blend": 0.1}]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn action_plan_binary_round_trips_and_rejects_forged_indices() {
        let source = sample_source();
        let plan = compile_actions(&source).unwrap();
        let mut w = Writer::default();
        plan.encode_binary(&mut w).unwrap();
        let mut r = Reader::new(&w.0);
        let decoded = ActionPlan::decode_binary(&mut r, &source).unwrap();
        r.done().unwrap();
        assert_eq!(decoded, plan);

        type MutatePlan = fn(&mut ActionPlan);
        let cases: &[(&str, MutatePlan)] = &[
            ("slot out of bounds", |p| p.bindings[0].slot = 99),
            ("clip out of bounds", |p| p.bindings[0].clip = 99),
            ("segment clip out of bounds", |p| {
                p.bindings[0].segments[0].clip = 99;
            }),
            ("negative segment remaining", |p| {
                p.bindings[0].segments[0].remaining = -0.1;
            }),
            ("self-blocked slot", |p| p.bindings[0].blocks[0] = 0),
            ("duplicate section index", |p| {
                p.bindings[0].sections = vec![0, 0];
            }),
            ("track event out of bounds", |p| {
                p.tracks[0][0].kind = Kind::Point(99);
            }),
            ("track marker out of bounds", |p| {
                p.tracks[0][0].kind = Kind::Marker(99);
            }),
            ("track time out of range", |p| {
                p.tracks[0][0].time = 2.5;
            }),
        ];
        for &(label, mutate) in cases {
            let mut forged = plan.clone();
            mutate(&mut forged);
            let mut w = Writer::default();
            forged.encode_binary(&mut w).unwrap();
            let mut r = Reader::new(&w.0);
            assert!(
                ActionPlan::decode_binary(&mut r, &source).is_err(),
                "{label}"
            );
        }
    }
}
