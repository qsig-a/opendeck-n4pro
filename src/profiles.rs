//! Switches OpenDeck profiles when the touch strip is swiped.

use std::{
    fs,
    path::{Path, PathBuf},
};

use openaction::{OpenActionResult, send_arbitrary_json};
use serde::{Deserialize, Serialize};

use crate::touch::Swipe;

#[derive(Serialize)]
struct SwitchProfileEvent<'a> {
    event: &'static str,
    device: &'a str,
    profile: &'a str,
}

#[derive(Deserialize)]
struct DeviceConfig {
    selected_profile: String,
}

/// OpenDeck has no API for listing profiles, so read them from its config folder.
/// Plugins are installed in `<config>/plugins/<id>.sdPlugin`.
fn profiles_dir() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let config = executable.parent()?.parent()?.parent()?;
    Some(config.join("profiles")).filter(|path| path.is_dir())
}

fn json_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| {
            let name = entry
                .file_name()
                .to_str()?
                .strip_suffix(".json")?
                .to_owned();
            Some(name)
        })
        .collect()
}

/// Profile IDs in alphabetical order. Profiles in a folder are named `folder/profile`.
fn list(dir: &Path) -> Vec<String> {
    let mut profiles = json_names(dir);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.path().is_dir()
            && let Some(folder) = entry.file_name().to_str()
        {
            let nested = json_names(&entry.path());
            profiles.extend(nested.iter().map(|name| format!("{folder}/{name}")));
        }
    }
    profiles.sort_by_key(|name| name.to_lowercase());
    profiles
}

/// `order` limits and orders the profiles. Names that don't exist are skipped,
/// because OpenDeck would create an empty profile for them.
fn target(dir: &Path, device: &str, order: Option<&[String]>, swipe: Swipe) -> Option<String> {
    let mut profiles = list(&dir.join(device));
    if let Some(order) = order {
        profiles = order
            .iter()
            .filter(|name| profiles.contains(name))
            .cloned()
            .collect();
    }
    let config = fs::read(dir.join(format!("{device}.json"))).ok()?;
    let selected = serde_json::from_slice::<DeviceConfig>(&config)
        .ok()?
        .selected_profile;

    let count = profiles.len();
    let next = match (profiles.iter().position(|name| *name == selected), swipe) {
        (_, _) if count == 0 => return None,
        // Swiping left pulls in the next page, like on a phone.
        (Some(current), Swipe::Left) => (current + 1) % count,
        (Some(current), Swipe::Right) => (current + count - 1) % count,
        (None, Swipe::Left) => 0,
        (None, Swipe::Right) => count - 1,
    };
    let profile = profiles.swap_remove(next);
    (profile != selected).then_some(profile)
}

pub async fn switch(device: &str, order: Option<&[String]>, swipe: Swipe) -> OpenActionResult<()> {
    let Some(dir) = profiles_dir() else {
        log::warn!("Can't switch profiles: OpenDeck's profile folder was not found");
        return Ok(());
    };
    let Some(profile) = target(&dir, device, order, swipe) else {
        log::info!("Swiped {swipe:?}, but there is no other profile to switch to");
        return Ok(());
    };
    log::info!("Swiped {swipe:?}, switching to profile {profile:?}");
    send_arbitrary_json(SwitchProfileEvent {
        event: "switchProfile",
        device,
        profile: &profile,
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipes_cycle_through_existing_profiles() {
        let dir = std::env::temp_dir().join(format!("opendeck-n4pro-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("deck/Games")).unwrap();
        for file in [
            "Default.json",
            "Default.json.bak",
            "work.json",
            "Games/Doom.json",
        ] {
            fs::write(dir.join("deck").join(file), "{}").unwrap();
        }
        let select = |name: &str| {
            let config = format!("{{\"selected_profile\": \"{name}\"}}");
            fs::write(dir.join("deck.json"), config).unwrap();
        };
        let go = |order: Option<&[String]>, swipe| target(&dir, "deck", order, swipe);

        select("Default");
        assert_eq!(go(None, Swipe::Left).as_deref(), Some("Games/Doom"));
        assert_eq!(go(None, Swipe::Right).as_deref(), Some("work"));
        select("work");
        assert_eq!(go(None, Swipe::Left).as_deref(), Some("Default"));

        let order = ["work", "Missing", "Default"].map(str::to_owned);
        assert_eq!(go(Some(&order), Swipe::Left).as_deref(), Some("Default"));
        select("Games/Doom");
        assert_eq!(go(Some(&order), Swipe::Left).as_deref(), Some("work"));
        assert_eq!(go(Some(&order), Swipe::Right).as_deref(), Some("Default"));

        // Nothing to switch to.
        assert_eq!(go(Some(&[]), Swipe::Left), None);
        assert_eq!(go(Some(&["Games/Doom".to_owned()]), Swipe::Left), None);
        assert_eq!(target(&dir, "unknown", None, Swipe::Left), None);

        fs::remove_dir_all(&dir).unwrap();
    }
}
