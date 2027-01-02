//! Distance payload shared between the streaming handoff and draw preparation.
//! The CPU reference and the native selector compare the same pre-squared boundaries.
use crate::fileloader::uid::AssetUid;
use crate::foundation::math::Vec3;
use std::sync::Arc;

pub const HIDDEN: u32 = u32::MAX;
#[derive(Clone, Debug, PartialEq)]
pub struct DrawTier {
    pub level: u8,
    pub enter_sq: f32,
    pub exit_sq: f32,
    pub geometry: AssetUid,
    pub materials: Arc<[Option<AssetUid>]>,
    pub ready: bool,
}

/// A missing tier has no row. A pending tier owns a boundary but no draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Payload {
    pub revision: u64,
    pub entry: u8,
    pub tiers: Vec<DrawTier>,
    pub max_range: f32,
    pub distance_scale: f32,
}

impl Payload {
    pub fn select(&self, world_sq: f32, source_scale: f32, previous: Option<u8>) -> Option<u8> {
        let distance = world_sq / (source_scale * source_scale);
        if distance > self.max_range * self.max_range {
            return None;
        }
        let d = distance / (self.distance_scale * self.distance_scale);
        let mut usable = self.tiers.iter().filter(|t| t.ready);
        let first = usable.next()?;
        if usable.next().is_none() {
            return Some(first.level);
        }
        let old =
            previous.and_then(|level| self.tiers.iter().find(|t| t.ready && t.level == level));
        let target = |include_pending: bool| {
            let mut selected = first;
            for tier in self.tiers.iter().filter(|t| include_pending || t.ready) {
                selected = tier;
                if d <= tier.enter_sq {
                    break;
                }
            }
            old.filter(|o| o.level < selected.level && d <= o.exit_sq)
                .unwrap_or(selected)
        };
        let desired = target(true);
        if desired.ready {
            return Some(desired.level);
        }
        Some(
            old.or_else(|| self.tiers.iter().find(|t| t.ready && t.level == self.entry))
                .unwrap_or_else(|| target(false))
                .level,
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub cell: Option<u32>,
    pub model: u64,
    pub cluster_disabled: bool,
    pub center: Option<Vec3>,
    pub payload: Option<Arc<Payload>>,
    pub committed: u8,
    pub selection: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(available: &[u8], pending: &[u8]) -> Payload {
        Payload {
            revision: 1,
            entry: 2,
            tiers: [40f32, 100., 200.]
                .into_iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let level = i as u8;
                    let ready = available.contains(&level);
                    (ready || pending.contains(&level)).then(|| DrawTier {
                        level,
                        ready,
                        enter_sq: t * t,
                        exit_sq: (t * 1.1).powi(2),
                        geometry: AssetUid::NIL,
                        materials: Arc::from([]),
                    })
                })
                .collect(),
            max_range: 210.,
            distance_scale: 1.,
        }
    }

    #[test]
    fn driven_permanent_gaps_and_transient_waits() {
        let gaps = payload(&[0, 2], &[]);
        let waits = payload(&[0, 2], &[1]);
        assert_eq!(gaps.select(40. * 40., 1., None), Some(0));
        assert_eq!(gaps.select(44. * 44., 1., Some(0)), Some(0));
        assert_eq!(gaps.select(3600., 1., Some(0)), Some(2));
        assert_eq!(waits.select(3600., 1., Some(0)), Some(0));
        assert_eq!(waits.select(3600., 1., None), Some(2));
        assert_eq!(waits.select(3600., 1., Some(1)), Some(2));
        assert_eq!(payload(&[], &[0, 1, 2]).select(0., 1., Some(0)), None);
    }

    #[test]
    fn driven_source_constraint_thresholds_and_history() {
        let a = payload(&[2], &[]);
        let b = payload(&[1, 2], &[]);
        assert_eq!(a.select(0., 1., Some(0)), Some(2));
        assert_eq!(b.select(0., 1., Some(0)), Some(1));
        assert_eq!(b.select(105. * 105., 1., Some(1)), Some(1));
        assert_eq!(b.select(105. * 105., 1., Some(2)), Some(2));
        assert_eq!(b.select(110. * 110., 1., Some(1)), Some(1));
        assert_eq!(b.select(111. * 111., 1., Some(1)), Some(2));
        assert_eq!(b.select(100. * 100., 1., Some(2)), Some(1));
        assert_eq!(b.select(210. * 210., 1., None), Some(2));
        assert_eq!(b.select(211. * 211., 1., Some(2)), None);
        assert_eq!(b.select(200. * 200., 2., Some(2)), Some(1));
    }
}
