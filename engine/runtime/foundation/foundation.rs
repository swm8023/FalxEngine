use std::fmt;
pub mod binary;
#[allow(unexpected_cfgs)]
pub mod collections;
pub mod hash;
#[path = "bevy_tasks/mod.rs"]
pub mod tasks;
#[path = "bevy_utils/mod.rs"]
pub mod utils;
#[path = "bevy_ptr/mod.rs"]
mod ptr_impl;
pub mod ptr {
    pub use super::ptr_impl::*;
    pub use crate::{deconstruct_moving_ptr, get_pattern, move_as_ptr};
}
pub mod log;
pub mod math;
#[cfg(not(target_arch = "wasm32"))]
pub mod worker_pool;

pub use math::{CameraPose, Transform};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn ensure(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error(message.into()))
    }
}

macro_rules! id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);
    };
}
id!(WorldId);
id!(ViewId);
id!(TargetId);
id!(PipelineId);

pub type Vec3 = [f32; 3];
pub fn add(a: Vec3, b: Vec3) -> Vec3 {
    (math::Vec3::from_array(a) + math::Vec3::from_array(b)).to_array()
}
pub fn sub(a: Vec3, b: Vec3) -> Vec3 {
    (math::Vec3::from_array(a) - math::Vec3::from_array(b)).to_array()
}
pub fn dot(a: Vec3, b: Vec3) -> f32 {
    math::Vec3::from_array(a).dot(math::Vec3::from_array(b))
}
pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    math::Vec3::from_array(a)
        .cross(math::Vec3::from_array(b))
        .to_array()
}
pub fn normalize(v: Vec3) -> Vec3 {
    math::normalize(math::Vec3::from_array(v)).to_array()
}
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub level: &'static str,
    pub message: String,
}
pub struct Logger {
    entries: std::collections::VecDeque<LogEntry>,
    capacity: usize,
}
impl Logger {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Default::default(),
            capacity: capacity.max(1),
        }
    }
    pub fn write(&mut self, level: &'static str, message: impl Into<String>) {
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(LogEntry {
            level,
            message: message.into(),
        });
    }
    pub fn entries(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_projection_preserves_near_plane_at_large_world_coordinates() {
        let camera = CameraPose {
            eye: [99_999.; 3],
            look_at: [0., 0.5, 0.],
            ..CameraPose::default()
        };
        assert!(camera.valid());
        let clip = camera.project([99_999. - 0.054_687_5; 3], 1.);
        assert!(clip[3] > 0. && clip[2] < 0., "clip position {clip:?}");
    }
}
