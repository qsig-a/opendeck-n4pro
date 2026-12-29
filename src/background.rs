//! The image behind the keys and the touch strip.
//!
//! The deck has one 800x480 panel. It keeps a background layer, which BGPIC
//! draws on, below the key images. Clearing a key reveals the background, and
//! key images sent as PNG can be transparent. Confirmed on V4.VSD N4 Pro.02.010.

use std::{
    collections::HashMap,
    io::{self, BufReader, Cursor},
    path::{Path, PathBuf},
    sync::Arc,
};

use image::{
    DynamicImage, ImageDecoder, ImageEncoder, ImageError, ImageReader, ImageResult, Rgb, RgbImage,
    Rgba, RgbaImage,
    codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder},
    imageops::FilterType,
};

use crate::{
    animation::Animation,
    config::{self, Config},
    mappings::{KEY_IMAGE_SIZE, PANEL_SIZE, STRIP_SIZE},
};

/// Pixels up to this level are fully transparent. JPEG noise in black areas stays below it.
const CLEAR_LEVEL: u8 = 24;
/// Pixels from this level are fully opaque. Those in between are blended.
const OPAQUE_LEVEL: u8 = 56;
/// The vendor's SDK keeps PNG key images below this size.
const MAX_KEY_PNG_BYTES: usize = 29_000;

pub struct Background {
    /// Upright and exactly `PANEL_SIZE`.
    image: RgbImage,
    /// Replaces `image` once its frames are loaded.
    animation: Option<Animation>,
    /// Show the background through near-black pixels of key and dial images.
    pub see_through: bool,
}

/// The background of each profile. All are loaded up front, so switching is quick.
#[derive(Default)]
pub struct Backgrounds {
    default: Option<Arc<Background>>,
    profiles: HashMap<String, Arc<Background>>,
}

impl Backgrounds {
    /// Loads the configured images, leaving out those that can't be used.
    pub fn from_config(config: &Config) -> Self {
        let load = |path| Background::load(path, config);
        let default = config.background.as_deref().and_then(load);
        let profiles = config
            .profile_backgrounds
            .iter()
            .filter_map(|(profile, path)| Some((profile.clone(), load(path)?)))
            .collect();
        Self::new(default, profiles, config.background_see_through)
    }

    pub fn new(
        default: Option<Background>,
        profiles: HashMap<String, Background>,
        see_through: bool,
    ) -> Self {
        // Without a default, the other profiles need black to cover the last image.
        let default = default.or_else(|| {
            let (width, height) = PANEL_SIZE;
            (!profiles.is_empty()).then(|| Background {
                image: RgbImage::new(width as u32, height as u32),
                animation: None,
                see_through,
            })
        });
        Self {
            default: default.map(Arc::new),
            profiles: profiles
                .into_iter()
                .map(|(profile, background)| (profile, Arc::new(background)))
                .collect(),
        }
    }

    pub fn depend_on_profile(&self) -> bool {
        !self.profiles.is_empty()
    }

    pub fn get(&self, profile: Option<&str>) -> Option<Arc<Background>> {
        profile
            .and_then(|profile| self.profiles.get(profile))
            .or(self.default.as_ref())
            .cloned()
    }
}

impl Background {
    /// Loads an image, or returns `None` with a warning if it can't be used.
    fn load(path: &Path, config: &Config) -> Option<Self> {
        let path = resolve_path(path)?;
        let load = || {
            // Opening a pipe or device could block forever.
            if !path.metadata()?.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file").into());
            }
            let animation = Animation::open(&path, config.background_fps)?;
            let image = match &animation {
                Some(animation) => animation.first_image()?,
                None => load_image(&path)?,
            };
            Ok::<_, ImageError>((image, animation))
        };
        match load() {
            Ok((image, animation)) => {
                log::info!("Loaded background {}", path.display());
                Some(Self {
                    animation,
                    ..Self::new(image, config.background_see_through)
                })
            }
            Err(err) => {
                log::warn!("Ignoring background {}: {err}", path.display());
                None
            }
        }
    }

    pub fn new(image: DynamicImage, see_through: bool) -> Self {
        Self {
            image: fit_panel(image, FilterType::Lanczos3),
            animation: None,
            see_through,
        }
    }

    /// What to show unless an animation is playing.
    pub fn image(&self) -> &RgbImage {
        &self.image
    }

    pub fn animation(&self) -> Option<&Animation> {
        self.animation.as_ref()
    }
}

/// Scales and crops around the centre to fill the panel.
pub fn fit_panel(image: DynamicImage, filter: FilterType) -> RgbImage {
    let (width, height) = PANEL_SIZE;
    flatten(image.resize_to_fill(width as u32, height as u32, filter))
}

/// The part of a panel image behind the touch strip, at the bottom.
pub fn crop_strip(panel: &RgbImage) -> RgbImage {
    let (width, height) = (STRIP_SIZE.0 as u32, STRIP_SIZE.1 as u32);
    let top = panel.height() - height;
    image::imageops::crop_imm(panel, 0, top, width, height).to_image()
}

/// The whole panel with `strip` drawn on it, so one frame updates both.
pub fn with_strip(panel: &RgbImage, strip: &RgbImage) -> RgbImage {
    let mut image = panel.clone();
    let top = image.height() - strip.height();
    image::imageops::replace(&mut image, strip, 0, i64::from(top));
    image
}

/// `~/` is the home folder. Other relative paths start in the config folder.
fn resolve_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    match path.strip_prefix("~") {
        Ok(rest) => Some(dirs::home_dir()?.join(rest)),
        // An absolute path replaces the folder.
        Err(_) => Some(config::config_dir()?.join(path)),
    }
}

fn load_image(path: &Path) -> ImageResult<DynamicImage> {
    let file = BufReader::new(std::fs::File::open(path)?);
    let mut decoder = ImageReader::new(file)
        .with_guessed_format()?
        .into_decoder()?;
    // Phone photos are often stored sideways with a rotation tag.
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Draws transparent images on black.
fn flatten(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [red, green, blue, alpha] = image.get_pixel(x, y).0;
        Rgb([red, green, blue].map(|value| mix(0, value, alpha)))
    })
}

/// OpenDeck's JPEGs have no transparency, so derive it from the brightest channel.
fn opacity(pixel: &Rgb<u8>) -> u8 {
    let [red, green, blue] = pixel.0;
    let level = red.max(green).max(blue).clamp(CLEAR_LEVEL, OPAQUE_LEVEL);
    let range = u16::from(OPAQUE_LEVEL - CLEAR_LEVEL);
    (u16::from(level - CLEAR_LEVEL) * 255 / range) as u8
}

fn mix(below: u8, above: u8, alpha: u8) -> u8 {
    let alpha = u32::from(alpha);
    ((u32::from(below) * (255 - alpha) + u32::from(above) * alpha + 127) / 255) as u8
}

/// Draws `image` on `canvas`, leaving near-black pixels transparent.
pub fn overlay_see_through(canvas: &mut RgbImage, image: &RgbImage, left: u32, top: u32) {
    for (x, y, pixel) in image.enumerate_pixels() {
        let alpha = opacity(pixel);
        let below = canvas.get_pixel_mut(left + x, top + y);
        for (below, above) in below.0.iter_mut().zip(pixel.0) {
            *below = mix(*below, above, alpha);
        }
    }
}

/// Encodes a key image as a PNG with transparent near-black pixels, ready to
/// send. Returns `None` if nothing would be transparent.
pub fn see_through_key(image: &DynamicImage) -> ImageResult<Option<Vec<u8>>> {
    let (width, height) = (KEY_IMAGE_SIZE.0 as u32, KEY_IMAGE_SIZE.1 as u32);
    let image = image
        .resize_exact(width, height, FilterType::Lanczos3)
        // The panel is mounted upside down.
        .rotate180()
        .into_rgb8();
    if image.pixels().all(|pixel| opacity(pixel) == 255) {
        return Ok(None);
    }
    let image = RgbaImage::from_fn(width, height, |x, y| {
        let pixel = image.get_pixel(x, y);
        match opacity(pixel) {
            0 => Rgba([0; 4]),
            alpha => Rgba([pixel[0], pixel[1], pixel[2], alpha]),
        }
    });

    let mut png = encode_png(&image, PngFilter::Adaptive)?;
    // Detailed images compress badly, so reduce colors until they fit.
    for bits in [6, 5, 4] {
        if png.len() <= MAX_KEY_PNG_BYTES {
            break;
        }
        let mut reduced = image.clone();
        for value in reduced.iter_mut() {
            *value = reduce_depth(*value, bits);
        }
        png = encode_png(&reduced, PngFilter::NoFilter)?;
    }
    Ok(Some(png))
}

/// Keeps the top `bits` of a value, still mapping 0 to 0 and 255 to 255.
fn reduce_depth(value: u8, bits: u8) -> u8 {
    let max = (1u16 << bits) - 1;
    (u16::from(value >> (8 - bits)) * 255 / max) as u8
}

fn encode_png(image: &RgbaImage, filter: PngFilter) -> ImageResult<Vec<u8>> {
    let mut png = Cursor::new(Vec::new());
    PngEncoder::new_with_quality(&mut png, CompressionType::Best, filter).write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb<u8> = Rgb([200, 0, 0]);
    const GREEN: Rgb<u8> = Rgb([0, 200, 0]);

    fn decode(png: &[u8]) -> RgbaImage {
        image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8()
    }

    #[test]
    fn fills_the_panel_by_cropping_evenly() {
        // Twice as wide as the panel's shape: the red quarters at the sides are cut off.
        let wide = RgbImage::from_fn(1600, 480, |x, _| {
            if (400..1200).contains(&x) { GREEN } else { RED }
        });
        // Twice as tall: the red quarters at the top and bottom are cut off.
        let tall = RgbImage::from_fn(
            400,
            480,
            |_, y| {
                if (120..360).contains(&y) { GREEN } else { RED }
            },
        );
        for image in [wide, tall] {
            let background = Background::new(DynamicImage::ImageRgb8(image), false);
            assert_eq!(background.image.dimensions(), (800, 480));
            for (x, y) in [(10, 10), (789, 10), (400, 240), (10, 469), (789, 469)] {
                assert_eq!(background.image.get_pixel(x, y), &GREEN);
            }
        }
    }

    #[test]
    fn transparent_backgrounds_are_drawn_on_black() {
        let image = RgbaImage::from_pixel(800, 480, Rgba([255, 255, 255, 0]));
        let background = Background::new(DynamicImage::ImageRgba8(image), false);
        assert_eq!(background.image.get_pixel(0, 0), &Rgb([0; 3]));
    }

    #[test]
    fn missing_or_unreadable_files_are_ignored() {
        let directory = std::env::temp_dir().join(format!("n4pro-bg-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let broken = directory.join("broken.png");
        std::fs::write(&broken, b"not an image").unwrap();
        let good = directory.join("good.jpg");
        // The content decides the format, not the extension.
        RgbImage::from_pixel(8, 8, GREEN)
            .save_with_format(&good, image::ImageFormat::Png)
            .unwrap();

        let load = |path: PathBuf| {
            Backgrounds::from_config(&Config {
                background: Some(path),
                ..Config::default()
            })
            .get(None)
        };
        assert!(load(directory.join("missing.png")).is_none());
        assert!(load(directory.clone()).is_none());
        assert!(load(broken.clone()).is_none());
        assert!(load(good.clone()).is_some());
        assert!(load(PathBuf::new()).is_none());
        assert!(
            Backgrounds::from_config(&Config::default())
                .get(None)
                .is_none()
        );

        // A profile whose image can't be used shares the default.
        let backgrounds = Backgrounds::from_config(&Config {
            background: Some(good.clone()),
            profile_backgrounds: [("Good", good), ("Broken", broken)]
                .map(|(profile, path)| (profile.to_owned(), path))
                .into(),
            ..Config::default()
        });
        let default = backgrounds.get(None).unwrap();
        assert!(Arc::ptr_eq(
            &backgrounds.get(Some("Broken")).unwrap(),
            &default
        ));
        assert!(!Arc::ptr_eq(
            &backgrounds.get(Some("Good")).unwrap(),
            &default
        ));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn resolves_home_relative_and_absolute_paths() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(resolve_path(Path::new("~/a.png")), Some(home.join("a.png")));
        assert_eq!(
            resolve_path(Path::new("a.png")),
            Some(config::config_dir().unwrap().join("a.png"))
        );
        let absolute = home.join("b.png");
        assert_eq!(resolve_path(&absolute), Some(absolute));
    }

    #[test]
    fn opacity_ramps_between_the_levels() {
        let at = |level| opacity(&Rgb([0, level, 0]));
        assert_eq!((at(0), at(CLEAR_LEVEL)), (0, 0));
        assert_eq!((at(OPAQUE_LEVEL), at(255)), (255, 255));
        assert_eq!(at((CLEAR_LEVEL + OPAQUE_LEVEL) / 2), 127);
        assert!((1..=255).all(|level| at(level) >= at(level - 1)));
    }

    #[test]
    fn key_png_is_upside_down_with_a_clear_background_despite_jpeg_noise() {
        // White square in the top left corner, sent through JPEG like OpenDeck does.
        let image = RgbImage::from_fn(144, 144, |x, y| {
            if x < 48 && y < 48 {
                Rgb([255; 3])
            } else {
                Rgb([0; 3])
            }
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 92)
            .encode_image(&image)
            .unwrap();
        let image = image::load_from_memory(&jpeg).unwrap();

        let key = decode(&see_through_key(&image).unwrap().unwrap());
        assert_eq!(key.dimensions(), (112, 112));
        assert_eq!(key.get_pixel(100, 100)[3], 255);
        assert!(key.get_pixel(100, 100)[0] > 250);
        // Everything more than a few pixels from the square is clear.
        for (x, y, pixel) in key.enumerate_pixels() {
            if x < 70 || y < 70 {
                assert_eq!(pixel, &Rgba([0; 4]), "at {x},{y}");
            }
        }
    }

    #[test]
    fn keys_without_dark_pixels_stay_opaque() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(144, 144, GREEN));
        assert!(see_through_key(&image).unwrap().is_none());
    }

    #[test]
    fn detailed_keys_stay_within_the_size_limit() {
        // Noise is the worst case for PNG. The left column is black, to need transparency.
        let mut seed = 1u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let image = RgbImage::from_fn(112, 112, |x, _| {
            if x == 0 {
                Rgb([0; 3])
            } else {
                Rgb([random(), random(), random()])
            }
        });
        let png = see_through_key(&DynamicImage::ImageRgb8(image))
            .unwrap()
            .unwrap();
        assert!(png.len() <= MAX_KEY_PNG_BYTES, "{} bytes", png.len());
        assert_eq!(decode(&png).get_pixel(111, 0)[3], 0);
    }
}
