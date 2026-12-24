use serde::de::Error as SerdeError;
use serde::{Deserialize, Deserializer, Serialize};

use alacritty_config_derive::{ConfigDeserialize, SerdeReplace};

/// Maximum configurable graphics image memory in MiB.
const MAX_GRAPHICS_MEMORY_MB: u32 = 4096;

/// Texture scaling filter used for Kitty graphics rendering.
#[derive(SerdeReplace, Deserialize, Serialize, Copy, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsFilter {
    #[default]
    Linear,
    Nearest,
}

/// Struct for kitty graphics related settings.
#[derive(ConfigDeserialize, Serialize, Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Graphics {
    memory_limit: GraphicsMemoryLimit,
    /// Texture sampling filter (`"linear"` or `"nearest"`).
    pub filter: GraphicsFilter,
}

impl Graphics {
    /// Maximum stored image memory in bytes.
    pub fn memory_limit_bytes(self) -> usize {
        self.memory_limit.0 as usize * 1024 * 1024
    }
}

#[derive(SerdeReplace, Serialize, Copy, Clone, Debug, PartialEq, Eq)]
struct GraphicsMemoryLimit(u32);

impl Default for GraphicsMemoryLimit {
    fn default() -> Self {
        Self(64)
    }
}

impl<'de> Deserialize<'de> for GraphicsMemoryLimit {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mb = u32::deserialize(deserializer)?;

        if mb == 0 || mb > MAX_GRAPHICS_MEMORY_MB {
            Err(SerdeError::custom(format!(
                "graphics memory limit must be between 1 and {MAX_GRAPHICS_MEMORY_MB} MiB ({mb})"
            )))
        } else {
            Ok(Self(mb))
        }
    }
}
