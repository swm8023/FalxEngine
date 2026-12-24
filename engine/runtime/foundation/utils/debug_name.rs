use alloc::{borrow::Cow, string::String};
use core::{fmt, ops::Deref};
use disqualified::ShortName;

#[cfg(not(feature = "ecs-monitor"))]
const DISABLED: &str = "<Enable the ecs-monitor feature to see the name>";

/// Stores a name only when ECS monitoring is enabled.
#[derive(Clone, PartialEq, Eq)]
pub struct DebugName {
    #[cfg(feature = "ecs-monitor")]
    name: Cow<'static, str>,
}

impl DebugName {
    pub const fn borrowed(_name: &'static str) -> Self {
        Self {
            #[cfg(feature = "ecs-monitor")]
            name: Cow::Borrowed(_name),
        }
    }

    pub fn owned(name: String) -> Self {
        Self::from_fn(|| name)
    }

    /// Skips formatting entirely when monitoring is disabled.
    pub fn from_fn(_make: impl FnOnce() -> String) -> Self {
        Self {
            #[cfg(feature = "ecs-monitor")]
            name: Cow::Owned(_make()),
        }
    }

    pub fn type_name<T>() -> Self {
        Self {
            #[cfg(feature = "ecs-monitor")]
            name: Cow::Borrowed(core::any::type_name::<T>()),
        }
    }

    pub fn type_name_of_val<T>(_: &T) -> Self {
        Self::type_name::<T>()
    }

    pub fn shortname(&self) -> ShortName<'_> {
        ShortName(self)
    }

    #[cfg(feature = "ecs-monitor")]
    pub fn as_string(&self) -> String {
        self.name.to_string()
    }
}

impl Deref for DebugName {
    type Target = str;

    fn deref(&self) -> &str {
        #[cfg(feature = "ecs-monitor")]
        return &self.name;
        #[cfg(not(feature = "ecs-monitor"))]
        return DISABLED;
    }
}

impl fmt::Display for DebugName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

impl fmt::Debug for DebugName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl From<Cow<'static, str>> for DebugName {
    fn from(_name: Cow<'static, str>) -> Self {
        Self {
            #[cfg(feature = "ecs-monitor")]
            name: _name,
        }
    }
}

impl From<DebugName> for Cow<'static, str> {
    fn from(_name: DebugName) -> Self {
        #[cfg(feature = "ecs-monitor")]
        return _name.name;
        #[cfg(not(feature = "ecs-monitor"))]
        return Cow::Borrowed(DISABLED);
    }
}

impl From<String> for DebugName {
    fn from(value: String) -> Self {
        Self::owned(value)
    }
}

impl From<&'static str> for DebugName {
    fn from(value: &'static str) -> Self {
        Self::borrowed(value)
    }
}
