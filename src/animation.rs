//! Animated backgrounds.
//!
//! The deck can't play files, so every frame is sent as a new background image.
//! It takes about 1.8 MB/s, measured on V4.VSD N4 Pro.02.010.

use std::{
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
    time::Duration,
};

use image::{
    AnimationDecoder, DynamicImage, ExtendedColorType, ImageError, ImageFormat, ImageReader,
    ImageResult, RgbImage,
    codecs::{gif::GifDecoder, jpeg::JpegEncoder},
    imageops::{self, FilterType},
};

use crate::{background::fit_panel, video::Video};

pub const MAX_FPS: u32 = 30;
/// Leaves about a third of the connection for key and dial images.
const BYTES_PER_SECOND: usize = 1_200_000;
/// JPEG qualities to try, until frames are small enough.
const QUALITIES: [u8; 4] = [75, 60, 50, 40];
/// Frames are kept in memory as JPEGs. Longer animations are cut off here.
const MAX_BYTES: usize = 64_000_000;
const STORED_QUALITY: u8 = 90;
/// How often to look for newly loaded frames.
pub const LOAD_INTERVAL: Duration = Duration::from_millis(20);
/// How long to wait if there is nothing to play.
const STILL: Duration = Duration::from_secs(3600);

struct Frame {
    /// Upright and exactly `PANEL_SIZE`.
    jpeg: Vec<u8>,
    /// When the next frame starts, from the start of the animation.
    end: Duration,
}

#[derive(Clone, Copy)]
enum Format {
    Gif,
    Video,
}

pub struct Animation {
    path: PathBuf,
    format: Format,
    fps: u32,
    /// Grows while loading.
    frames: RwLock<Vec<Frame>>,
    loaded: OnceLock<()>,
}

impl Animation {
    /// `None` if the file isn't of an animated format. Doesn't read the frames yet.
    pub fn open(path: &Path, fps: u32) -> ImageResult<Option<Self>> {
        let format = ImageReader::open(path)?.with_guessed_format()?.format();
        let format = if format == Some(ImageFormat::Gif) {
            Format::Gif
        } else if Video::matches(path)? {
            Format::Video
        } else {
            return Ok(None);
        };
        Ok(Some(Self {
            path: path.to_owned(),
            format,
            fps: fps.clamp(1, MAX_FPS),
            frames: RwLock::default(),
            loaded: OnceLock::new(),
        }))
    }

    /// Reads all frames, which can take seconds. They can be played in the meantime.
    pub fn load(&self) {
        self.loaded.get_or_init(|| match self.read_frames() {
            Ok(()) => log::info!(
                "Loaded {} frames of {}",
                self.frames.read().unwrap().len(),
                self.path.display()
            ),
            Err(err) => log::warn!("Can't play {}: {err}", self.path.display()),
        });
    }

    /// The image to show while the rest is loading.
    pub fn first_image(&self) -> ImageResult<DynamicImage> {
        match self.format {
            Format::Gif => ImageReader::open(&self.path)?
                .with_guessed_format()?
                .decode(),
            Format::Video => {
                let mut video = Video::open(&self.path)?;
                let (frame, _) = video.next_frame()?.ok_or_else(|| missing("no frames"))?;
                Ok(video.image(&frame))
            }
        }
    }

    fn read_frames(&self) -> ImageResult<()> {
        // GIF delays are multiples of 10 ms, so round down to those. Video times
        // can be off by a rounding error.
        let shortest = Duration::from_millis(u64::from(1000 / self.fps / 10 * 10 - 1));
        let mut loader = Loader {
            frames: &self.frames,
            start: Duration::ZERO,
            end: Duration::ZERO,
            shortest,
            bytes: 0,
        };
        let result = match self.format {
            Format::Gif => self.read_gif(&mut loader),
            Format::Video => self.read_video(&mut loader),
        };
        if let Err(err) = result {
            if loader.bytes == 0 {
                return Err(err);
            }
            // Play what is there of a damaged file.
            log::warn!("{} is damaged: {err}", self.path.display());
        }
        if loader.is_full() {
            log::warn!(
                "{} is too long, so only the first {} seconds are played",
                self.path.display(),
                loader.end.as_secs()
            );
        }
        Ok(())
    }

    fn read_gif(&self, loader: &mut Loader) -> ImageResult<()> {
        let decoder = GifDecoder::new(BufReader::new(File::open(&self.path)?))?;
        for frame in decoder.into_frames() {
            let frame = frame?;
            let mut delay = Duration::from(frame.delay());
            // Browsers do this too, and many GIFs rely on it.
            if delay <= Duration::from_millis(10) {
                delay = Duration::from_millis(100);
            }
            let end = loader.end + delay;
            loader.push(end, || DynamicImage::ImageRgba8(frame.into_buffer()))?;
            if loader.is_full() {
                break;
            }
        }
        Ok(())
    }

    fn read_video(&self, loader: &mut Loader) -> ImageResult<()> {
        let mut video = Video::open(&self.path)?;
        let mut next = video.next_frame()?;
        while let Some((frame, start)) = next {
            // Still show this frame if the next one is damaged.
            let following = video.next_frame();
            let end = match &following {
                Ok(Some((_, end))) => *end,
                _ => start + video.last_duration(),
            };
            loader.push(end, || video.image(&frame))?;
            if loader.is_full() {
                break;
            }
            next = following?;
        }
        Ok(())
    }

    /// The frame to show after playing for `elapsed`, and how long to wait for
    /// the next. `None` if no frame is loaded yet.
    pub fn position(&self, elapsed: Duration) -> Option<(usize, Duration)> {
        // Checked first, because loading can finish at any time.
        let loaded = self.loaded.get().is_some();
        let frames = self.frames.read().unwrap();
        let last = frames.len().checked_sub(1)?;
        let length = frames[last].end;
        if loaded && (last == 0 || length.is_zero()) {
            return Some((0, STILL));
        }
        let time = if loaded {
            Duration::from_nanos((elapsed.as_nanos() % length.as_nanos()) as u64)
        } else if elapsed < length {
            elapsed
        } else {
            // Loading is slower than playing.
            return Some((last, LOAD_INTERVAL));
        };
        let index = frames.partition_point(|frame| frame.end <= time);
        Some((index, frames[index].end - time))
    }

    pub fn frame(&self, index: usize) -> ImageResult<RgbImage> {
        let frames = self.frames.read().unwrap();
        let frame = frames.get(index).ok_or_else(|| missing("no such frame"))?;
        let image = image::load_from_memory_with_format(&frame.jpeg, ImageFormat::Jpeg)?;
        Ok(image.into_rgb8())
    }
}

/// Adds frames to an animation.
struct Loader<'a> {
    frames: &'a RwLock<Vec<Frame>>,
    /// When the last frame starts and ends.
    start: Duration,
    end: Duration,
    /// Frames shorter than this are extended by skipping the ones after them.
    shortest: Duration,
    bytes: usize,
}

impl Loader<'_> {
    fn is_full(&self) -> bool {
        self.bytes > MAX_BYTES
    }

    /// Adds a frame that is shown until `end`.
    fn push(&mut self, end: Duration, image: impl FnOnce() -> DynamicImage) -> ImageResult<()> {
        let start = self.end;
        let end = end.max(start);
        if self.bytes > 0 && start - self.start < self.shortest {
            if let Some(last) = self.frames.write().unwrap().last_mut() {
                last.end = end;
            }
            self.end = end;
            return Ok(());
        }
        let jpeg = encode(&fit_panel(image(), FilterType::Triangle), STORED_QUALITY)?;
        self.bytes += jpeg.len();
        (self.start, self.end) = (start, end);
        self.frames.write().unwrap().push(Frame { jpeg, end });
        Ok(())
    }
}

/// Frames that are ready to send. They stay valid until a dial image changes.
#[derive(Default)]
pub struct FrameCache {
    revision: u64,
    frames: Vec<Option<Vec<u8>>>,
    /// Index in `QUALITIES`. Never improves, so that the quality doesn't flicker.
    quality: usize,
}

impl FrameCache {
    /// Drops the frames if they were made for another revision of the dial images.
    pub fn validate(&mut self, revision: u64) {
        if self.revision != revision {
            self.revision = revision;
            self.frames.clear();
        }
    }

    pub fn get(&self, index: usize) -> Option<&[u8]> {
        self.frames.get(index)?.as_deref()
    }

    /// Encodes a finished frame for the panel, small enough to keep up with `animation`.
    pub fn insert(
        &mut self,
        animation: &Animation,
        index: usize,
        image: &RgbImage,
    ) -> ImageResult<()> {
        // The panel is mounted upside down.
        let image = imageops::rotate180(image);
        let limit = BYTES_PER_SECOND / animation.fps as usize;
        let mut jpeg = encode(&image, QUALITIES[self.quality])?;
        while jpeg.len() > limit && self.quality + 1 < QUALITIES.len() {
            self.quality += 1;
            jpeg = encode(&image, QUALITIES[self.quality])?;
        }
        if self.frames.len() <= index {
            self.frames.resize_with(index + 1, || None);
        }
        self.frames[index] = Some(jpeg);
        Ok(())
    }
}

fn missing(message: &str) -> ImageError {
    io::Error::new(io::ErrorKind::NotFound, message).into()
}

fn encode(image: &RgbImage, quality: u8) -> ImageResult<Vec<u8>> {
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality).encode(
        image.as_raw(),
        image.width(),
        image.height(),
        ExtendedColorType::Rgb8,
    )?;
    Ok(jpeg)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{Delay, Rgb, Rgba, RgbaImage, codecs::gif::GifEncoder};

    /// Saves a GIF of plain frames, each with a delay in milliseconds.
    pub fn write_gif(name: &str, frames: &[(Rgb<u8>, u32)]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("n4pro-{name}-{}.gif", std::process::id()));
        let mut encoder = GifEncoder::new(File::create(&path).unwrap());
        for &(Rgb([red, green, blue]), delay) in frames {
            let image = RgbaImage::from_pixel(80, 48, Rgba([red, green, blue, 255]));
            let delay = Delay::from_numer_denom_ms(delay, 1);
            encoder
                .encode_frame(image::Frame::from_parts(image, 0, 0, delay))
                .unwrap();
        }
        path
    }

    fn ends(name: &str, fps: u32, delays: &[u32]) -> Vec<u128> {
        let frames: Vec<_> = delays.iter().map(|&delay| (Rgb([0; 3]), delay)).collect();
        let path = write_gif(name, &frames);
        let animation = Animation::open(&path, fps).unwrap().unwrap();
        animation.load();
        std::fs::remove_file(path).unwrap();
        animation
            .frames
            .read()
            .unwrap()
            .iter()
            .map(|f| f.end.as_millis())
            .collect()
    }

    #[test]
    fn frames_above_the_limit_are_skipped_without_changing_the_speed() {
        assert_eq!(ends("same", 20, &[50; 4]), [50, 100, 150, 200]);
        assert_eq!(ends("half", 20, &[30; 4]), [60, 120]);
        assert_eq!(ends("faster", 30, &[30; 4]), [30, 60, 90, 120]);
        assert_eq!(ends("mixed", 20, &[20, 20, 20, 200, 40]), [60, 260, 300]);
        // Browsers play these at 10 fps.
        assert_eq!(ends("none", 20, &[0, 10]), [100, 200]);
    }

    /// Five frames at 10 fps with B-frames, stored sideways. The right half is
    /// white and the left half changes color.
    const VIDEO: &[u8] = include_bytes!("testdata/rotated.mp4");

    fn write_video(name: &str, contents: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("n4pro-{name}-{}.mp4", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn plays_videos_upright_and_in_order() {
        let path = write_video("video", VIDEO);
        let animation = Animation::open(&path, 25).unwrap().unwrap();
        animation.load();
        let first = fit_panel(animation.first_image().unwrap(), FilterType::Triangle);
        std::fs::remove_file(path).unwrap();
        let ends: Vec<_> = animation
            .frames
            .read()
            .unwrap()
            .iter()
            .map(|f| f.end.as_millis())
            .collect();
        assert_eq!(ends, [100, 200, 300, 400, 500]);

        let check = |image: &RgbImage, color: [u8; 3]| {
            for (x, expected) in [(200, color), (600, [255; 3])] {
                let actual = image.get_pixel(x, 240).0;
                let close = actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 16);
                assert!(close, "{actual:?} instead of {expected:?}");
            }
        };
        let colors = [[200, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0], [0; 3]];
        check(&first, colors[0]);
        for (index, color) in colors.into_iter().enumerate() {
            check(&animation.frame(index).unwrap(), color);
        }
    }

    #[test]
    fn broken_videos_are_not_played() {
        // Cut off at several places, and with the codec changed to an unsupported one.
        let mut files: Vec<_> = [9, 40, VIDEO.len() / 2, VIDEO.len() - 9]
            .map(|length| VIDEO[..length].to_vec())
            .into();
        let mut other = VIDEO.to_vec();
        let codec = other.windows(4).position(|name| name == b"avc1");
        let codec = codec.filter(|&position| position > 32).unwrap_or_else(|| {
            32 + other[32..]
                .windows(4)
                .position(|name| name == b"avc1")
                .unwrap()
        });
        other[codec..codec + 4].copy_from_slice(b"xxxx");
        files.push(other);
        for (index, contents) in files.iter().enumerate() {
            let path = write_video(&format!("broken{index}"), contents);
            let animation = Animation::open(&path, 25).unwrap().unwrap();
            let result = animation.first_image();
            animation.load();
            std::fs::remove_file(path).unwrap();
            assert!(result.is_err(), "{index}");
        }
    }

    #[test]
    fn position_repeats_and_drops_late_frames() {
        let frames = [100, 200, 50].map(|delay| (Rgb([0; 3]), delay));
        let path = write_gif("position", &frames);
        let animation = Animation::open(&path, 20).unwrap().unwrap();
        animation.load();
        std::fs::remove_file(path).unwrap();
        for (elapsed, index, left) in [
            (0, 0, 100),
            (99, 0, 1),
            (100, 1, 200),
            (340, 2, 10),
            (350, 0, 100),
            (3500 + 120, 1, 180),
        ] {
            assert_eq!(
                animation.position(Duration::from_millis(elapsed)),
                Some((index, Duration::from_millis(left))),
                "{elapsed}"
            );
        }
    }

    #[test]
    fn plays_while_loading() {
        let animation = Animation {
            path: PathBuf::new(),
            format: Format::Gif,
            fps: 25,
            frames: RwLock::default(),
            loaded: OnceLock::new(),
        };
        let at = |elapsed| animation.position(Duration::from_millis(elapsed));
        assert_eq!(at(0), None);
        let add = |end| {
            animation.frames.write().unwrap().push(Frame {
                jpeg: Vec::new(),
                end: Duration::from_millis(end),
            });
        };
        add(100);
        assert_eq!(at(30), Some((0, Duration::from_millis(70))));
        // Holds the last frame instead of starting over.
        assert_eq!(at(130), Some((0, LOAD_INTERVAL)));
        add(200);
        assert_eq!(at(130), Some((1, Duration::from_millis(70))));
        animation.loaded.set(()).unwrap();
        assert_eq!(at(230), Some((0, Duration::from_millis(70))));
    }

    #[test]
    fn single_frames_and_other_formats_are_not_played() {
        let path = write_gif("single", &[(Rgb([0; 3]), 100)]);
        let animation = Animation::open(&path, 20).unwrap().unwrap();
        animation.load();
        assert_eq!(animation.position(Duration::from_secs(9)), Some((0, STILL)));
        RgbImage::new(8, 8)
            .save_with_format(&path, ImageFormat::Png)
            .unwrap();
        assert!(Animation::open(&path, 20).unwrap().is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn detailed_frames_are_compressed_more() {
        let path = write_gif("detailed", &[(Rgb([0; 3]), 50)]);
        let animation = Animation::open(&path, 20).unwrap().unwrap();
        std::fs::remove_file(path).unwrap();
        // Repeatable noise, worse than any real image.
        let noise = RgbImage::from_fn(800, 480, |x, y| {
            let value = (x * 7919 + y * 104_729).wrapping_mul(2_654_435_761);
            Rgb([(value >> 24) as u8, (value >> 16) as u8, (value >> 8) as u8])
        });
        let mut cache = FrameCache::default();
        cache.insert(&animation, 0, &noise).unwrap();
        assert_eq!(cache.quality, QUALITIES.len() - 1);
        cache.validate(0);
        assert!(cache.get(0).is_some());
        cache.validate(1);
        assert!(cache.get(0).is_none());
    }
}
