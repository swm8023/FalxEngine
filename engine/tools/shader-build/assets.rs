pub(crate) mod native;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderTarget {
    Web,
    Dx12,
    Vulkan,
}
