use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::led_config::LedConfig;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StripTaps {
    /// Send a touch event with the tapped position.
    #[default]
    Touch,
    /// Press the knob below, for actions that don't handle touch events.
    Press,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// `None` — no vibration command sent; `Some(true|false)` — enable/disable
    /// on connect. Only applied on devices whose firmware supports it.
    pub vibration: Option<bool>,
    /// Override automatic BGPIC selection for connected devices.
    pub bgpic: Option<bool>,
    /// Remove detected padding from full-width strip images when enabled.
    pub auto_crop: bool,
    /// What a tap on the touch strip does.
    pub strip_taps: StripTaps,
    /// Image shown behind the keys and the touch strip.
    pub background: Option<PathBuf>,
    /// Images that replace `background` in the OpenDeck profiles with these names.
    pub profile_backgrounds: BTreeMap<String, PathBuf>,
    /// Show the background through near-black pixels of key and dial images.
    pub background_see_through: bool,
    /// Animated backgrounds play at most this many frames per second.
    pub background_fps: u32,
    pub leds: LedConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            vibration: None,
            bgpic: None,
            auto_crop: false,
            strip_taps: StripTaps::default(),
            background: None,
            profile_backgrounds: BTreeMap::new(),
            background_see_through: false,
            background_fps: 25,
            leds: LedConfig::default(),
        }
    }
}

/// Loads `config.toml`, then applies `leds.toml` on top of it (if present) as
/// an override for just the `[leds]` section.
pub fn load() -> Config {
    let mut config = config_path("config.toml")
        .and_then(read_toml::<Config>)
        .unwrap_or_default();

    if let Some(leds) = config_path("leds.toml").and_then(read_toml::<LedConfig>) {
        config.leds = leds;
    }

    config.leds = config.leds.resolved_colors();
    config
}

pub(crate) fn read_toml<T: for<'de> Deserialize<'de>>(path: PathBuf) -> Option<T> {
    let contents = fs::read_to_string(&path).ok()?;
    match toml::from_str::<T>(&contents) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("Failed to parse {}: {e}", path.display());
            None
        }
    }
}

pub(crate) fn config_path(name: &str) -> Option<PathBuf> {
    Some(config_dir()?.join(name))
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("opendeck-n4pro"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_settings_are_optional() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config.background, None);
        assert!(!config.background_see_through);
        assert!(config.profile_backgrounds.is_empty());
        assert_eq!(config.background_fps, 25);

        let config: Config =
            toml::from_str("background = \"~/deck.png\"\nbackground_see_through = true").unwrap();
        assert_eq!(config.background, Some(PathBuf::from("~/deck.png")));
        assert!(config.background_see_through);

        let config: Config =
            toml::from_str("[profile_backgrounds]\nSecond = \"a.png\"\n\"My games\" = \"b.png\"")
                .unwrap();
        assert_eq!(config.background, None);
        assert_eq!(
            config.profile_backgrounds,
            BTreeMap::from([
                ("Second".to_owned(), PathBuf::from("a.png")),
                ("My games".to_owned(), PathBuf::from("b.png")),
            ])
        );
    }
}
