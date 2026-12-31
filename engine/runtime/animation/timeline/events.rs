//! Sweep the half-open travel interval in playback order. Sync markers are
//! diagnostic hits, separate from gameplay events indexing Clip.events.
use super::{Clip, Edge, Event, Program, Travel, compile::Kind, duration, split};
use crate::foundation::{Error, Result, ensure};

impl Travel {
    pub(super) fn validate(self, program: &Program, looping: bool) -> Result<()> {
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
        if !looping {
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
    step_start: usize,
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
    pub fn begin_step(&mut self, event_start: usize) {
        self.step_start = event_start;
        self.markers.clear();
    }

    fn is_open(&self, token: u64, clip: usize, notify: usize, cycle: i64) -> bool {
        self.open
            .iter()
            .any(|e| e.token == token && e.clip == clip && e.notify == notify && e.cycle == cycle)
    }

    fn retire(&mut self, matches: impl Fn(&Event) -> bool) {
        self.open.retain(|e| {
            if !matches(e) {
                return true;
            }
            self.pending.push(Event {
                offset: 0.,
                edge: Edge::End,
                progress: 0.,
                dt: 0.,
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

    fn emit_tick(&self, mut event: Event, out: &mut Vec<Event>) {
        // Coalesce sub-sweeps within one step when an unrelated slot cut split advance_slots.
        let start = self.step_start.min(out.len());
        if let Some(pos) = out[start..].iter().rposition(|e| {
            e.token == event.token
                && e.clip == event.clip
                && e.notify == event.notify
                && e.cycle == event.cycle
        }) {
            let idx = start + pos;
            if out[idx].edge == Edge::Tick {
                event.dt += out[idx].dt;
                out.remove(idx);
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
                            progress: 0.,
                            dt: 0.,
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
                if edge == Edge::End
                    && span > 0.
                    && sweep.seconds > 0.
                    && self.is_open(token, clip, notify, cycle)
                    && let Some(end) = def.events[notify].end
                {
                    let n = &def.events[notify];
                    let overlap_start = low.max(f64::from(n.time));
                    let overlap_end = high.min(f64::from(end));
                    if overlap_end > overlap_start {
                        let tick_dt = ((overlap_end - overlap_start) / span * sweep.seconds) as f32;
                        self.emit_tick(
                            Event {
                                clip,
                                notify,
                                token,
                                cycle,
                                offset,
                                edge: Edge::Tick,
                                progress: 1.,
                                dt: tick_dt,
                            },
                            out,
                        );
                    }
                }
                self.emit(
                    Event {
                        clip,
                        notify,
                        token,
                        cycle,
                        offset,
                        edge,
                        progress: 0.,
                        dt: 0.,
                    },
                    out,
                );
            }
            if cycle == last && span > 0. && sweep.seconds > 0. {
                for (notify, n) in def.events.iter().enumerate() {
                    let Some(end) = n.end else {
                        continue;
                    };
                    if !self.is_open(token, clip, notify, cycle) {
                        continue;
                    }
                    let overlap_start = low.max(f64::from(n.time));
                    let overlap_end = high.min(f64::from(end));
                    if overlap_end <= overlap_start {
                        continue;
                    }
                    let window_len = f64::from(end) - f64::from(n.time);
                    let active_end = if reverse { overlap_start } else { overlap_end };
                    let progress = if reverse {
                        (f64::from(end) - active_end) / window_len
                    } else {
                        (active_end - f64::from(n.time)) / window_len
                    };
                    let tick_dt = ((overlap_end - overlap_start) / span * sweep.seconds) as f32;
                    let distance = ((cycle - first) as f64 * length + active_end - origin).abs();
                    let elapsed = (distance / span).min(1.) * sweep.seconds;
                    let offset = (sweep.offset + elapsed) as f32;
                    self.emit_tick(
                        Event {
                            clip,
                            notify,
                            token,
                            cycle,
                            offset,
                            edge: Edge::Tick,
                            progress: progress.clamp(0., 1.) as f32,
                            dt: tick_dt,
                        },
                        out,
                    );
                }
            }
            if cycle == last {
                break;
            }
            cycle += if reverse { -1 } else { 1 };
        }
    }
}
