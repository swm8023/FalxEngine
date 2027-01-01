//! Scene settings are persistent. Build independent clock and weather resources
//! once per World, advance each with its simulation delta, and sample read-only.
use crate::{
    ecs::{Component, Resource},
    fileloader::ecs_asset::FalxComponent,
    foundation::{Result, ensure},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod render_params;
pub mod shader_globals;

pub use shader_globals::{
    SHADER_GLOBALS_GROUP, SHADER_GLOBALS_PATH, SHADER_GLOBALS_TYPE_KEY, ShaderGlobalDefault,
    ShaderGlobalField, ShaderGlobalType, ShaderGlobalsConfig,
};

/// Initial values authored on the root map. A placement of another map
/// keeps its own record but cannot replace the playing World's resources.
#[derive(Component, FalxComponent, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[falx(
    key = "falx.environment_settings",
    column_with = crate::scene::components::columns::owned::<Self>(),
    label = "初始时间与天气",
    category = "环境"
)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentSettings {
    pub hour: f64,
    /// Clock seconds per simulation second. Negative speeds run backwards.
    pub speed: f64,
    pub paused: bool,
    pub default_weather: String,
    pub weights: BTreeMap<String, f64>,
}

impl Default for EnvironmentSettings {
    fn default() -> Self {
        Self {
            hour: 0.,
            speed: 1.,
            paused: false,
            default_weather: "default".into(),
            weights: BTreeMap::new(),
        }
    }
}

impl EnvironmentSettings {
    pub fn build(&self) -> Result<(WorldClock, WeatherState)> {
        let mut clock = WorldClock {
            hour: normalize_hour(self.hour)?,
            speed: 1.,
            paused: self.paused,
        };
        clock.set_speed(self.speed)?;
        let weights = WeatherWeights::new(&self.default_weather, self.weights.clone())?;
        Ok((
            clock,
            WeatherState {
                default_key: self.default_weather.clone(),
                current: weights,
                transition: None,
            },
        ))
    }
}

pub(crate) fn normalize_hour(hour: f64) -> Result<f64> {
    ensure(hour.is_finite(), "time of day must be finite")?;
    let h = hour.rem_euclid(24.);
    // A tiny negative remainder can round up to exactly 24.
    Ok(if h == 24. || h == 0. { 0. } else { h })
}

fn check_seconds(dt: f64) -> Result<()> {
    ensure(
        dt.is_finite() && dt >= 0.,
        "expected finite, nonnegative seconds",
    )
}

#[derive(Resource, Clone, Debug)]
pub struct WorldClock {
    hour: f64,
    speed: f64,
    paused: bool,
}

impl WorldClock {
    pub fn hour(&self) -> f64 {
        self.hour
    }
    pub fn speed(&self) -> f64 {
        self.speed
    }
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn seek(&mut self, hour: f64) -> Result<()> {
        self.hour = normalize_hour(hour)?;
        Ok(())
    }

    pub fn set_speed(&mut self, speed: f64) -> Result<()> {
        ensure(speed.is_finite(), "clock speed must be finite")?;
        self.speed = speed;
        Ok(())
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn advance(&mut self, simulation_dt: f64) -> Result<()> {
        check_seconds(simulation_dt)?;
        if !self.paused {
            self.seek(self.hour + (simulation_dt * self.speed / 3600.) % 24.)?;
        }
        Ok(())
    }
}

/// A non-empty, normalized vector, always iterated in stable weather key order.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherWeights(BTreeMap<String, f64>);

impl WeatherWeights {
    pub fn new<K: Into<String>>(
        default: &str,
        weights: impl IntoIterator<Item = (K, f64)>,
    ) -> Result<Self> {
        ensure(!default.trim().is_empty(), "empty default weather key")?;
        let mut values = BTreeMap::new();
        for (key, weight) in weights {
            let key = key.into();
            ensure(!key.trim().is_empty(), "empty weather key")?;
            if !weight.is_finite() || weight < 0. {
                return Err(crate::foundation::Error(format!(
                    "invalid weather weight for {key}"
                )));
            }
            ensure(
                values.insert(key, weight).is_none(),
                "duplicate weather key",
            )?;
        }
        let max = values.values().copied().fold(0., f64::max);
        if max == 0. {
            return Ok(Self(BTreeMap::from([(default.into(), 1.)])));
        }
        // Scale first so that even two f64::MAX weights have a finite total.
        let sum: f64 = values.values().map(|w| w / max).sum();
        values.retain(|_, w| {
            *w = (*w / max) / sum;
            *w > 0.
        });
        Ok(Self(values))
    }

    pub fn get(&self, key: &str) -> f64 {
        self.0.get(key).copied().unwrap_or(0.)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, f64)> {
        self.0.iter().map(|(k, v)| (k.as_str(), *v))
    }
}

#[derive(Clone, Debug)]
struct Transition {
    start: WeatherWeights,
    target: WeatherWeights,
    elapsed: f64,
    duration: f64,
}

#[derive(Resource, Clone, Debug)]
pub struct WeatherState {
    default_key: String,
    current: WeatherWeights,
    transition: Option<Transition>,
}

impl WeatherState {
    pub fn weights(&self) -> &WeatherWeights {
        &self.current
    }
    pub fn target(&self) -> &WeatherWeights {
        self.transition
            .as_ref()
            .map_or(&self.current, |t| &t.target)
    }
    pub fn progress(&self) -> f64 {
        self.transition
            .as_ref()
            .map_or(1., |t| t.elapsed / t.duration)
    }

    /// Call after the target assets are ready. Invalid commands keep the active transition.
    pub fn transition<K: Into<String>>(
        &mut self,
        weights: impl IntoIterator<Item = (K, f64)>,
        seconds: f64,
    ) -> Result<()> {
        check_seconds(seconds)?;
        let target = WeatherWeights::new(&self.default_key, weights)?;
        if seconds == 0. {
            self.current = target;
            self.transition = None;
        } else {
            self.transition = Some(Transition {
                start: self.current.clone(),
                target,
                duration: seconds,
                elapsed: 0.,
            });
        }
        Ok(())
    }

    pub fn advance(&mut self, simulation_dt: f64) -> Result<()> {
        check_seconds(simulation_dt)?;
        let Some(t) = &mut self.transition else {
            return Ok(());
        };
        if simulation_dt == 0. {
            return Ok(());
        }
        t.elapsed += simulation_dt;
        if t.elapsed >= t.duration {
            self.current = t.target.clone();
            self.transition = None;
        } else {
            let alpha = t.elapsed / t.duration;
            // Always sample the original endpoints, including keys absent from the target.
            // Reuse owned keys after the first step of a transition.
            for (key, weight) in &mut self.current.0 {
                *weight = t.start.get(key) * (1. - alpha);
            }
            for (key, weight) in t.target.iter() {
                if let Some(value) = self.current.0.get_mut(key) {
                    *value += weight * alpha;
                } else {
                    self.current.0.insert(key.to_owned(), weight * alpha);
                }
            }
            self.current.0.retain(|_, w| *w > 0.);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
