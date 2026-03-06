use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelPresetId {
    Default,
    Fast,
    Research,
}

impl ModelPresetId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Fast => "fast",
            Self::Research => "research",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPreset {
    pub preset: ModelPresetId,
    pub slug: String,
    pub description: String,
    pub context_window: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCatalog {
    presets: Vec<ModelPreset>,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self {
            presets: vec![
                ModelPreset {
                    preset: ModelPresetId::Default,
                    slug: "grok-4.20-experimental-beta-0304-reasoning".to_string(),
                    description: "Primary coding and reasoning preset.".to_string(),
                    context_window: 2_000_000,
                },
                ModelPreset {
                    preset: ModelPresetId::Fast,
                    slug: "grok-4.20-experimental-beta-0304-non-reasoning".to_string(),
                    description: "Lower-friction preset for simpler requests.".to_string(),
                    context_window: 2_000_000,
                },
                ModelPreset {
                    preset: ModelPresetId::Research,
                    slug: "grok-4.20-multi-agent-experimental-beta-0304".to_string(),
                    description: "Native multi-agent preset for deep research.".to_string(),
                    context_window: 2_000_000,
                },
            ],
        }
    }
}

impl ModelCatalog {
    pub fn presets(&self) -> &[ModelPreset] {
        &self.presets
    }

    pub fn by_preset(&self, preset: ModelPresetId) -> Option<&ModelPreset> {
        self.presets.iter().find(|entry| entry.preset == preset)
    }

    pub fn by_slug(&self, slug: &str) -> Option<&ModelPreset> {
        self.presets.iter().find(|entry| entry.slug == slug)
    }
}
