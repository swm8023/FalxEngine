use std::fmt;
pub mod binary;
#[path = "collections/collections.rs"]
pub mod collections;
pub mod hash;
#[path = "tasks/tasks.rs"]
pub mod tasks;
#[path = "utils/utils.rs"]
pub mod utils;
pub mod ptr;
pub mod log;
pub mod math;
pub mod property_meta;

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
