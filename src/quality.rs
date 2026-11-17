//! Quality presets, selectable at launch with DERELICT_QUALITY=low|medium|high.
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
    /// Integrated GPUs: no MSAA, flashlight still lights the scene but does not
    /// cast shadows.
    Low,
    /// Default: no MSAA, but the flashlight casts shadows at half resolution.
    #[default]
    Medium,
    /// Dedicated GPUs: 4x MSAA and full-resolution shadows.
    High,
}

impl Quality {
    pub fn from_env() -> Self {
        Self::from_name(&std::env::var("DERELICT_QUALITY").unwrap_or_default())
    }

    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "low" | "potato" => Self::Low,
            "high" | "ultra" => Self::High,
            _ => Self::Medium,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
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
    fn names_round_trip_and_default_to_medium() {
        assert_eq!(Quality::from_name("low"), Quality::Low);
        assert_eq!(Quality::from_name(" LOW "), Quality::Low);
        assert_eq!(Quality::from_name("high"), Quality::High);
        assert_eq!(Quality::from_name(""), Quality::Medium);
        assert_eq!(Quality::from_name("nonsense"), Quality::Medium);
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            assert_eq!(Quality::from_name(q.name()), q);
        }
    }

    #[test]
    fn quality_costs_are_ordered() {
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
