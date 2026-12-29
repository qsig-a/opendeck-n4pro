use mirajazz::{
    device::DeviceQuery,
    types::{HidDeviceInfo, ImageFormat, ImageMirroring, ImageMode, ImageRotation},
};

// Must be unique between all the plugins, 2 characters long and match `DeviceNamespace` field in `manifest.json`.
// opendeck-akp05 uses "n4", so this plugin needs a different one.
pub const DEVICE_NAMESPACE: &str = "vp";
pub const DEVICE_NAME: &str = "VSDInside N4 Pro";

pub const ROW_COUNT: usize = 2;
pub const COL_COUNT: usize = 5;
pub const KEY_COUNT: usize = 15;
pub const ENCODER_COUNT: usize = 4;
/// OpenDeck has no swipe events, so swipes turn an extra knob after the real
/// ones. It has no display and can't be pressed.
pub const SWIPE_ENCODER: u8 = ENCODER_COUNT as u8;
pub const DEVICE_TYPE: u8 = 7; // StreamDeckPlus
pub const PROTOCOL_VERSION: usize = 3;

pub const VSDINSIDE_VID: u16 = 0x5548;
pub const VSD_N4_PRO_PID: u16 = 0x1023;

pub const QUERIES: &[DeviceQuery] = &[DeviceQuery::new(65440, 1, VSDINSIDE_VID, VSD_N4_PRO_PID)];

/// The screen behind the keys and the touch strip.
pub const PANEL_SIZE: (usize, usize) = (800, 480);
/// Frame size the vendor app uses for the continuous touch strip.
pub const STRIP_SIZE: (usize, usize) = (800, 130);

pub const KEY_IMAGE_SIZE: (usize, usize) = (112, 112);
/// Per-dial strip images, used when the firmware lacks the continuous strip.
pub const TOUCH_IMAGE_SIZE: (usize, usize) = (176, 112);

pub fn image_format(size: (usize, usize)) -> ImageFormat {
    ImageFormat {
        mode: ImageMode::JPEG,
        size,
        rotation: ImageRotation::Rot180,
        mirror: ImageMirroring::None,
    }
}

/// Whether to draw the strip as one continuous image. Confirmed on
/// V4.VSD N4 Pro.02.010; `bgpic` in the config overrides the detection.
pub fn uses_full_strip(firmware: Option<&str>, bgpic: Option<bool>) -> bool {
    bgpic.unwrap_or_else(|| {
        firmware
            .and_then(|firmware| strip_firmware_version(firmware, "V4."))
            .is_some_and(|version| version >= (2, 10))
    })
}

fn strip_firmware_version(firmware: &str, prefix: &str) -> Option<(u8, u16)> {
    let (family_and_series, build) = firmware.trim_end_matches('\0').rsplit_once('.')?;
    let (family, series) = family_and_series.rsplit_once('.')?;
    if family.strip_prefix(prefix)?.is_empty()
        || series.len() != 2
        || build.len() != 3
        || !series
            .bytes()
            .chain(build.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((series.parse().ok()?, build.parse().ok()?))
}

#[derive(Debug, Clone)]
pub struct CandidateDevice {
    pub id: String,
    pub dev: HidDeviceInfo,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_full_strip_by_firmware_and_override() {
        for (firmware, bgpic, expected) in [
            (Some("V4.VSD N4 Pro.02.009"), None, false),
            (Some("V4.VSD N4 Pro.02.010"), None, true),
            (Some("V4.VSD N4 Pro.02.010\0"), None, true),
            (Some("V4.VSD N4 Pro.02.011"), None, true),
            (Some("V4.VSD N4 Pro.02."), None, false),
            (Some("V4.VSD N4 Pro.02.+10"), None, false),
            (None, None, false),
            (None, Some(true), true),
            (Some("V4.VSD N4 Pro.02.010"), Some(false), false),
        ] {
            assert_eq!(
                uses_full_strip(firmware, bgpic),
                expected,
                "{firmware:?} {bgpic:?}"
            );
        }
    }

    #[test]
    fn namespace_matches_the_manifest() {
        let manifest = include_str!("../manifest.json");
        assert!(manifest.contains(&format!("\"DeviceNamespace\": \"{DEVICE_NAMESPACE}\"")));
    }
}
