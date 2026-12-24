use core::fmt::Display;

/// Size in bytes, displayed using binary units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemorySize(pub u64);

impl MemorySize {
    pub const fn new(bytes: usize) -> Self {
        MemorySize(bytes as u64)
    }

    pub const fn as_bytes(&self) -> usize {
        self.0 as usize
    }

    pub fn as_kilobytes(&self) -> f64 {
        self.0 as f64 / 1024.0
    }

    pub fn as_megabytes(&self) -> f64 {
        self.as_kilobytes() / 1024.0
    }

    pub fn as_gigabytes(&self) -> f64 {
        self.as_megabytes() / 1024.0
    }

    pub fn as_terabytes(&self) -> f64 {
        self.as_gigabytes() / 1024.0
    }
}

impl Display for MemorySize {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            n if n >= 1 << 40 => write!(f, "{:.2} TiB", self.as_terabytes()),
            n if n >= 1 << 30 => write!(f, "{:.2} GiB", self.as_gigabytes()),
            n if n >= 1 << 20 => write!(f, "{:.2} MiB", self.as_megabytes()),
            n if n >= 1 << 10 => write!(f, "{:.2} KiB", self.as_kilobytes()),
            bytes => write!(f, "{bytes} B"),
        }
    }
}
