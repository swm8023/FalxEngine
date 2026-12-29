//! Sweep the half-open travel interval in playback order. Sync markers are
//! diagnostic hits, separate from gameplay events indexing Clip.events.
use super::{Clip, Edge, Event, Program, Travel, compile::Kind, duration, split};
use crate::foundation::{Error, Result, ensure};

impl Travel {
    pub(super) fn validate(self, program: &Program) -> Result<()> {
        let clip = program
            .source
            .clips
            .get(self.clip)
            .ok_or_else(|| Error(format!("unknown travel clip {}", self.clip)))?;
        let length = duration(clip);
        ensure(
            self.from.is_finite() && self.to.is_finite(),
            "non-finite animation travel",
        )?;
        if !clip.looping {
            let range = 0.0..=length;
            return ensure(
                range.contains(&self.from) && range.contains(&self.to),
                "non-looping animation travel outside clip",
            );
        }
        // Tiny ranges and extreme speeds can otherwise require more events
        // than a player can materialize. Reject the whole step, never truncate.
        let keys = program.actions.tracks[self.clip].len();
        let full_cycles = ((self.to - self.from).abs() / length).floor();
        ensure(
            self.from.abs().max(self.to.abs()) / length < i64::MAX as f64
                && full_cycles * keys as f64 <= 1_048_576.,
            "animation travel too large",
        )
    }
}

/// The wall-clock interval within this step. A sequence plays each clip
/// once even if that asset normally wraps in the base state machine.
#[derive(Clone, Copy)]
pub(super) struct Sweep {
    pub offset: f64,
    pub seconds: f64,
    pub looping: bool,
}

#[derive(Clone, Debug)]
pub(super) struct MarkerHit {
    pub clip: usize,
    pub marker: usize,
    pub token: u64,
    pub cycle: i64,
    pub offset: f32,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Signals {
    pub open: Vec<Event>,
    pub pending: Vec<Event>,
    pub markers: Vec<MarkerHit>,
}

pub(super) fn contains(time: f64, start: f32, end: f32, reverse: bool) -> bool {
    let (start, end) = (f64::from(start), f64::from(end));
    if reverse {
        start < time && time <= end
    } else {
        start <= time && time < end
    }
}

impl Signals {
    fn retire(&mut self, matches: impl Fn(&Event) -> bool) {
        self.open.retain(|e| {
            if !matches(e) {
                return true;
            }
            self.pending.push(Event {
                offset: 0.,
                edge: Edge::End,
                ..e.clone()
            });
            false
        });
    }

    pub fn close(&mut self, token: u64) {
        self.retire(|e| e.token == token);
    }

    pub fn seek(&mut self, token: u64, clip: &Clip, time: f64, looping: bool) {
        let reverse = clip.speed < 0.;
        let (cycle, local) = split(clip, time, looping, reverse);
        self.retire(|e| {
            if e.token != token {
                return false;
            }
            let n = &clip.events[e.notify];
            e.cycle != cycle
                || !n
                    .end
                    .is_some_and(|end| contains(local, n.time, end, reverse))
        });
    }

    fn emit(&mut self, event: Event, out: &mut Vec<Event>) {
        if event.edge != Edge::Point {
            let active = self.open.iter().position(|e| {
                e.token == event.token
                    && e.clip == event.clip
                    && e.notify == event.notify
                    && e.cycle == event.cycle
            });
            match (event.edge, active) {
                (Edge::Begin, None) => self.open.push(event.clone()),
                (Edge::End, Some(i)) => {
                    self.open.remove(i);
                }
                _ => return, // A seek can land inside the very same window.
            }
        }
        out.push(event);
    }

    pub fn scan(
        &mut self,
        program: &Program,
        travel: Travel,
        token: u64,
        changed: bool,
        sweep: Sweep,
        out: &mut Vec<Event>,
    ) {
        let Travel {
            clip,
            from,
            to,
            entered,
        } = travel;
        let def = &program.source.clips[clip];
        let keys = &program.actions.tracks[clip];
        if keys.is_empty() || def.speed == 0. {
            return;
        }
        let reverse = to < from || (to == from && def.speed < 0.);
        let length = duration(def);
        let (first, origin) = split(def, from, sweep.looping, reverse);
        let (last, dest) = split(def, to, sweep.looping, reverse);
        if changed || entered {
            // Joining midway through a window must produce a matching Begin.
            // A synchronized leader change excludes points at the origin.
            for (notify, n) in def.events.iter().enumerate() {
                if let Some(end) = n.end
                    && contains(origin, n.time, end, reverse)
                    && !(entered && origin == f64::from(if reverse { end } else { n.time }))
                {
                    self.emit(
                        Event {
                            clip,
                            notify,
                            token,
                            cycle: first,
                            offset: sweep.offset as f32,
                            edge: Edge::Begin,
                        },
                        out,
                    );
                }
            }
        }
        let span = (to - from).abs();
        if span == 0. && !entered {
            return;
        }
        let mut cycle = first;
        loop {
            let (mut low, mut high) = (0., length);
            if reverse {
                if cycle == first {
                    high = origin;
                }
                if cycle == last {
                    low = dest;
                }
            } else {
                if cycle == first {
                    low = origin;
                }
                if cycle == last {
                    high = dest;
                }
            }
            let left = keys.partition_point(|k| f64::from(k.time) < low);
            let right = keys.partition_point(|k| f64::from(k.time) <= high);
            for i in left..right {
                let key = keys[if reverse { right - 1 - (i - left) } else { i }];
                let time = f64::from(key.time);
                if !entered && cycle == first && time == origin {
                    continue;
                }
                let distance = ((cycle - first) as f64 * length + time - origin).abs();
                let elapsed = if span == 0. {
                    0.
                } else {
                    (distance / span).min(1.) * sweep.seconds
                };
                let offset = (sweep.offset + elapsed) as f32;
                let (notify, edge) = match key.kind {
                    Kind::Marker(marker) => {
                        self.markers.push(MarkerHit {
                            clip,
                            marker,
                            token,
                            cycle,
                            offset,
                        });
                        continue;
                    }
                    Kind::Point(i) => (i, Edge::Point),
                    Kind::Begin(i) => (i, if reverse { Edge::End } else { Edge::Begin }),
                    Kind::End(i) => (i, if reverse { Edge::Begin } else { Edge::End }),
                };
                self.emit(
                    Event {
                        clip,
                        notify,
                        token,
                        cycle,
                        offset,
                        edge,
                    },
                    out,
                );
            }
            if cycle == last {
                break;
            }
            cycle += if reverse { -1 } else { 1 };
        }
    }
}
