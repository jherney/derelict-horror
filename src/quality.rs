//! Quality presets, selectable at launch with DERELICT_QUALITY=low|medium|high.
//! The low preset is the default for integrated GPUs and also reduces window
//! resolution; set DERELICT_QUALITY=medium or high for a larger window.
//!
//! The game is a corridor shooter with a real-time shadow-casting flashlight,
//! which is the expensive part on integrated GPUs. Rather than pick one
//! trade-off for everyone, the two costs that actually matter are exposed:
//! MSAA sample count and flashlight shadow-map size.

use bevy::light::DirectionalLightShadowMap;
use bevy::prelude::*;
use bevy::render::view::Msaa;

#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Integrated GPUs: no MSAA, no flashlight shadows, and a smaller window.
    #[default]
    Low,
    /// No MSAA; flashlight shadows at half resolution.
    Medium,
    /// Dedicated GPUs: 4x MSAA and full-resolution shadows.
    High,
}

impl Quality {
    pub fn from_env() -> Self {
        let name = std::env::var("DERELICT_QUALITY").unwrap_or_default();
        if !name.trim().is_empty() && Self::parse(&name).is_none() {
            warn!("unknown DERELICT_QUALITY {name:?}; using low (try low, medium or high)");
        }
        Self::from_name(&name)
    }

    /// Recognized preset name or alias, or `None` for anything else.
    fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "low" | "potato" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" | "ultra" => Some(Self::High),
            _ => None,
        }
    }

    /// Like [`Self::parse`], falling back to the default preset.
    pub fn from_name(name: &str) -> Self {
        Self::parse(name).unwrap_or_default()
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn window_size(self) -> (u32, u32) {
        match self {
            Self::Low => (960, 540),
            Self::Medium | Self::High => (1280, 720),
        }
    }

    pub fn msaa(self) -> Msaa {
        match self {
            Self::Low | Self::Medium => Msaa::Off,
            Self::High => Msaa::Sample4,
        }
    }

    pub fn flashlight_shadows(self) -> bool {
        !matches!(self, Self::Low)
    }

    /// Spots and directionals share the DirectionalLightShadowMap resource.
    pub fn shadow_map_size(self) -> usize {
        match self {
            Self::Low => 512,
            Self::Medium => 1024,
            Self::High => 2048,
        }
    }

    pub fn shadow_map(self) -> DirectionalLightShadowMap {
        DirectionalLightShadowMap {
            size: self.shadow_map_size(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_default_to_low() {
        assert_eq!(Quality::from_name("low"), Quality::Low);
        assert_eq!(Quality::from_name(" LOW "), Quality::Low);
        assert_eq!(Quality::from_name("high"), Quality::High);
        assert_eq!(Quality::from_name(""), Quality::Low);
        assert_eq!(Quality::from_name("nonsense"), Quality::Low);
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            assert_eq!(Quality::from_name(q.name()), q);
        }
    }

    #[test]
    fn quality_costs_are_ordered() {
        assert_eq!(Quality::Low.window_size(), (960, 540));
        assert_eq!(Quality::Medium.window_size(), (1280, 720));
        assert_eq!(Quality::Low.shadow_map_size(), 512);
        assert!(Quality::Low.shadow_map_size() < Quality::Medium.shadow_map_size());
        assert!(Quality::Medium.shadow_map_size() < Quality::High.shadow_map_size());
        assert!(!Quality::Low.flashlight_shadows());
        assert!(Quality::Medium.flashlight_shadows());
        assert_eq!(Quality::Low.msaa().samples(), 1);
        assert_eq!(Quality::High.msaa().samples(), 4);
    }

    #[test]
    fn shadow_map_size_stays_a_power_of_two() {
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            assert!(q.shadow_map_size().is_power_of_two());
        }
    }
}
