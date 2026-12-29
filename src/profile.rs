//! Finds out which OpenDeck profile is active.
//!
//! OpenDeck has no event for this. It saves the name in `profiles/<device>.json`
//! in its config folder, right after clearing the display for a profile switch.

use std::path::{Path, PathBuf};

use serde::Deserialize;

pub struct ProfileFile(PathBuf);

#[derive(Deserialize)]
struct DeviceConfig {
    selected_profile: String,
}

impl ProfileFile {
    pub fn new(device_id: &str) -> Option<Self> {
        // OpenDeck starts plugins in `<config folder>/plugins/<plugin>`. This also
        // finds the folder when OpenDeck keeps it somewhere else, as Flatpak does.
        let from_plugin = std::env::current_dir()
            .ok()
            .and_then(|dir| Some(dir.parent()?.parent()?.join("profiles")));
        let from_user = dirs::config_dir().map(|dir| dir.join("opendeck").join("profiles"));
        let folder = [from_plugin, from_user]
            .into_iter()
            .flatten()
            .find(|folder| folder.is_dir());
        if folder.is_none() {
            log::warn!("Can't find OpenDeck's profiles, so `profile_backgrounds` has no effect");
        }
        Some(Self::in_folder(&folder?, device_id))
    }

    pub fn in_folder(folder: &Path, device_id: &str) -> Self {
        Self(folder.join(format!("{device_id}.json")))
    }

    /// The active profile, or `None` if it can't be read. That is normal for a
    /// moment while OpenDeck replaces the file.
    pub async fn read(&self) -> Option<String> {
        let contents = tokio::fs::read(&self.0).await.ok()?;
        let config: DeviceConfig = serde_json::from_slice(&contents).ok()?;
        Some(config.selected_profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_the_selected_profile() {
        let folder =
            std::env::temp_dir().join(format!("opendeck-n4pro-profile-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = ProfileFile::in_folder(&folder, "vp-1");
        let mut results = vec![file.read().await];
        for contents in [r#"{ "selected_profile": "Games/Second" }"#, "{", "{}"] {
            std::fs::write(folder.join("vp-1.json"), contents).unwrap();
            results.push(file.read().await);
        }
        std::fs::remove_dir_all(&folder).unwrap();

        assert_eq!(results, [None, Some("Games/Second".to_owned()), None, None]);
    }
}
