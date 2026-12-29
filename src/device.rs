use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_url::DataUrl;
use image::{
    DynamicImage, GenericImageView, ImageResult, RgbImage, imageops::FilterType,
    load_from_memory_with_format,
};
use mirajazz::{
    device::Device, error::MirajazzError, images::convert_image_with_format,
    state::DeviceStateUpdate,
};
use openaction::{OpenActionResult, device_plugin, global_events::SetImageEvent};
use tokio::{
    sync::Notify,
    time::{interval, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    DEVICES,
    animation::{Animation, FrameCache},
    background::{self, Background, Backgrounds},
    config::{self, StripTaps},
    inputs::{self, InputEvent},
    led_control,
    managed_device::ManagedDevice,
    mappings::{
        COL_COUNT, CandidateDevice, DEVICE_NAME, DEVICE_TYPE, ENCODER_COUNT, KEY_COUNT,
        KEY_IMAGE_SIZE, PROTOCOL_VERSION, ROW_COUNT, STRIP_SIZE, SWIPE_ENCODER, TOUCH_IMAGE_SIZE,
        image_format, uses_full_strip,
    },
    profile::ProfileFile,
    touch::{Swipe, Touch, TouchTracker},
};

/// Initializes a device and listens for events
pub async fn device_task(candidate: CandidateDevice, token: CancellationToken) {
    log::info!("Running device task for {:?}", candidate);

    let initialize = async {
        let device = connect(&candidate).await?;
        let cfg = config::load();
        let firmware = device.firmware_version.as_deref();
        let full_strip = uses_full_strip(firmware, cfg.bgpic);

        if full_strip {
            log::info!(
                "Using full-width touch strip on {:04x}:{:04x}, firmware {}",
                device.vid,
                device.pid,
                firmware
                    .map(|version| version.trim_end_matches('\0'))
                    .unwrap_or("unknown"),
            );
        }

        let strip = if full_strip {
            let backgrounds = tokio::task::block_in_place(|| Backgrounds::from_config(&cfg));
            let profile_file = if backgrounds.depend_on_profile() {
                ProfileFile::new(&candidate.id)
            } else {
                None
            };
            let strip = StripCanvas::new(cfg.auto_crop, backgrounds, profile_file);
            strip.refresh_profile().await;
            Some(strip)
        } else {
            if cfg.background.is_some() || !cfg.profile_backgrounds.is_empty() {
                log::warn!("Ignoring the background, because the continuous strip is off");
            }
            None
        };
        device.set_brightness(50).await?;
        clear_display(&device, strip.as_ref()).await?;

        Ok((device, strip, cfg))
    };
    let device: Result<_, MirajazzError> = tokio::select! {
        biased;
        _ = token.cancelled() => return,
        result = initialize => result,
    };
    let (device, strip, cfg) = match device {
        Ok(device) => device,
        Err(err) => {
            log::error!("Device {} initialization failed: {err}", candidate.id);
            return;
        }
    };

    let device = Arc::new(ManagedDevice::new(device, token.clone(), strip));
    tokio::select! {
        biased;
        _ = token.cancelled() => {},
        _ = async {
            // Publish before applying the LED state and before OpenDeck can send images.
            DEVICES.write().await.insert(candidate.id.clone(), device.clone());
            if let Err(err) = apply_config(&device, &cfg).await {
                log::error!("Device {} initialization failed: {err}", candidate.id);
                return;
            }
            if let Err(err) = device_plugin::register_device(
                candidate.id.clone(), DEVICE_NAME.to_owned(),
                ROW_COUNT as u8, COL_COUNT as u8, SWIPE_ENCODER + 1, DEVICE_TYPE,
            ).await {
                log::error!("Device {} registration failed: {err}", candidate.id);
                return;
            }
            tokio::select! {
                _ = device_events_task(&candidate, &device, &cfg) => {},
                _ = keepalive_task(&candidate, &device) => {},
                _ = profile_task(&candidate, &device) => {},
                _ = animation_task(&candidate, &device) => {},
            }
        } => {},
    };

    token.cancel();
    log::info!("Shutting down device {:?}", candidate);

    if timeout(Duration::from_secs(2), device.shutdown())
        .await
        .is_err()
    {
        log::warn!("Device {} shutdown timed out", candidate.id);
    }

    log::info!("Device task finished for {:?}", candidate);
}

async fn apply_config(device: &ManagedDevice, cfg: &config::Config) -> Result<(), MirajazzError> {
    log::info!("Applying config: {cfg:?}");
    led_control::apply_to_device(device, &cfg.leds).await?;

    if let Some(enabled) = cfg.vibration {
        log::info!("Setting vibration: {enabled}");
        device
            .with_awake_device(async |device| device.set_vibration(enabled).await)
            .await?;
    }
    Ok(())
}

pub async fn connect(candidate: &CandidateDevice) -> Result<Device, MirajazzError> {
    let result = Device::connect(&candidate.dev, PROTOCOL_VERSION, KEY_COUNT, ENCODER_COUNT).await;

    match result {
        Ok(device) => Ok(device.with_supports_both_encoder_states(false)),
        Err(e) => {
            log::error!("Error while connecting to device: {e}");

            Err(e)
        }
    }
}

/// Handles events from device to OpenDeck
async fn device_events_task(
    candidate: &CandidateDevice,
    device: &ManagedDevice,
    cfg: &config::Config,
) -> Result<(), MirajazzError> {
    log::info!("Connecting to {} for incoming events", candidate.id);

    let reader = device.get_reader();
    let mut touch = TouchTracker::default();

    log::info!("Connected to {} for incoming events", candidate.id);

    log::info!("Reader is ready for {}", candidate.id);

    loop {
        log::debug!("Reading updates...");

        let updates = match inputs::read_updates(&reader, &mut touch).await {
            Ok(updates) => updates,
            Err(e) => {
                if !device.handle_error(&candidate.id, e) {
                    break;
                }

                continue;
            }
        };

        for update in updates {
            log::debug!("New update: {:#?}", update);

            let id = candidate.id.clone();

            match update {
                InputEvent::Device(DeviceStateUpdate::ButtonDown(key)) => {
                    device_plugin::key_down(id, key).await.unwrap()
                }
                InputEvent::Device(DeviceStateUpdate::ButtonUp(key)) => {
                    device_plugin::key_up(id, key).await.unwrap()
                }
                InputEvent::Device(DeviceStateUpdate::EncoderDown(encoder)) => {
                    device_plugin::encoder_down(id, encoder).await.unwrap();
                }
                InputEvent::Device(DeviceStateUpdate::EncoderUp(encoder)) => {
                    device_plugin::encoder_up(id, encoder).await.unwrap();
                }
                InputEvent::Device(DeviceStateUpdate::EncoderTwist(encoder, val)) => {
                    device_plugin::encoder_change(id, encoder, val as i16)
                        .await
                        .unwrap();
                }
                InputEvent::Touch(touch) => {
                    handle_touch(id, cfg, touch).await.unwrap();
                }
            }
        }
    }

    Ok(())
}

async fn handle_touch(id: String, cfg: &config::Config, touch: Touch) -> OpenActionResult<()> {
    match touch {
        Touch::Tap { dial, x, y, hold } => match cfg.strip_taps {
            StripTaps::Touch => device_plugin::touchscreen_press(id, dial, x, y, hold).await,
            StripTaps::Press => {
                device_plugin::encoder_down(id.clone(), dial).await?;
                device_plugin::encoder_up(id, dial).await
            }
        },
        Touch::Swipe(swipe) => {
            let ticks = match swipe {
                Swipe::Left => -1,
                Swipe::Right => 1,
            };
            device_plugin::encoder_change(id, SWIPE_ENCODER, ticks).await
        }
    }
}

/// Sends periodic keepalives to the device to maintain connection
async fn keepalive_task(
    candidate: &CandidateDevice,
    device: &ManagedDevice,
) -> Result<(), MirajazzError> {
    let mut interval = interval(Duration::from_secs(10));

    loop {
        interval.tick().await;

        log::debug!("Sending keepalive to {}", candidate.id);

        let Err(e) = device.keep_alive().await else {
            continue;
        };
        if !device.handle_error(&candidate.id, e) {
            break;
        }
    }

    Ok(())
}

/// Catches profile changes that no cleared display announced in time.
async fn profile_task(candidate: &CandidateDevice, device: &ManagedDevice) {
    if !device.depends_on_profile() {
        return std::future::pending().await;
    }
    let mut interval = interval(Duration::from_secs(1));

    loop {
        interval.tick().await;

        if let Err(e) = device.refresh_profile().await
            && !device.handle_error(&candidate.id, e)
        {
            break;
        }
    }
}

/// Plays the background if it is animated.
async fn animation_task(candidate: &CandidateDevice, device: &ManagedDevice) {
    loop {
        if let Err(e) = device.animate().await
            && !device.handle_error(&candidate.id, e)
        {
            break;
        }
        // Only reached after an error. Don't repeat one quickly.
        sleep(Duration::from_secs(1)).await;
    }
}

fn map_position(mut position: u8, is_encoder: bool) -> Result<u8, MirajazzError> {
    if is_encoder {
        position += 10;
    }
    let position = match position {
        0 => 10,
        1 => 11,
        2 => 12,
        3 => 13,
        4 => 14,
        5 => 5,
        6 => 6,
        7 => 7,
        8 => 8,
        9 => 9,
        10 => 0,
        11 => 1,
        12 => 2,
        13 => 3,
        _ => {
            log::error!("Invalid key position");
            return Err(MirajazzError::BadData);
        }
    };
    Ok(position)
}

/// Handles different combinations of "set image" event, including clearing the specific buttons and whole device
pub async fn handle_set_image(
    device: &Device,
    evt: SetImageEvent,
    strip: Option<&StripCanvas>,
) -> Result<(), MirajazzError> {
    let is_encoder = evt.controller.as_deref() == Some("Encoder");
    if is_encoder && evt.position == Some(SWIPE_ENCODER) {
        return Ok(());
    }
    let encoder_strip = strip.filter(|_| is_encoder);
    match (evt.position, evt.image) {
        (Some(position), Some(image)) => {
            log::debug!("Setting image for button {}", position);
            let dial = position;
            let position = map_position(position, is_encoder)?;

            // OpenDeck sends image as a data url, so parse it using a library
            let url = DataUrl::process(image.as_str()).unwrap(); // Isn't expected to fail, so unwrap it is
            let (body, _fragment) = url.decode_to_vec().unwrap(); // Same here

            // Allow only image/jpeg mime for now
            if url.mime_type().subtype != "jpeg" {
                log::error!("Incorrect mime type: {}", url.mime_type());

                return Ok(()); // Not a fatal error, enough to just log it
            }

            let image = load_from_memory_with_format(body.as_slice(), image::ImageFormat::Jpeg)?;

            if let Some(strip) = encoder_strip {
                return strip.set_dial(device, dial, Some(image)).await;
            }

            let format = image_format(if is_encoder {
                TOUCH_IMAGE_SIZE
            } else {
                KEY_IMAGE_SIZE
            });
            // The panel conversion stretches into `format.size`, which distorts
            // dial images (OpenDeck renders 200x100, the N4 strip is 176x112):
            // pre-fit encoder images preserving aspect ratio, so that stretch
            // becomes a no-op.
            let image = if is_encoder {
                fit_into(image, format.size, FilterType::Nearest)
            } else {
                image
            };

            let see_through = strip.is_some_and(StripCanvas::see_through);
            let png = if see_through && !is_encoder {
                background::see_through_key(&image)?
            } else {
                None
            };
            match png {
                Some(png) => device.write_image(position, &png).await?,
                None => device.set_button_image(position, format, image).await?,
            }
            device.flush().await?;
        }
        (Some(position), None) => {
            if let Some(strip) = encoder_strip {
                return strip.set_dial(device, position, None).await;
            }
            let position = map_position(position, is_encoder)?;
            device.clear_button_image(position).await?;
            device.flush().await?;
        }
        (None, None) => {
            if let Some(strip) = strip {
                strip.wait_for_profile_switch().await;
            }
            clear_display(device, strip).await?;
        }
        _ => {}
    }

    Ok(())
}

/// How long to wait for OpenDeck to save the new profile after clearing the display.
const PROFILE_SAVE_TIMEOUT: Duration = Duration::from_millis(250);

/// One continuous strip canvas per connection, with a quarter for each dial.
pub struct StripCanvas {
    auto_crop: bool,
    backgrounds: Backgrounds,
    /// Only set if the background depends on the profile.
    profile_file: Option<ProfileFile>,
    state: Mutex<StripState>,
    background_changed: Notify,
}

struct StripState {
    profile: Option<String>,
    background: Option<Arc<Background>>,
    /// The frame of an animated background on the deck.
    frame: Option<usize>,
    /// The frame that `panel`, `empty` and `pixels` show. It can be older than
    /// `frame`, because the deck often gets frames that were drawn before.
    drawn_frame: Option<usize>,
    /// Changes with the dial images.
    revision: u64,
    /// The background without dial images.
    panel: Option<RgbImage>,
    /// What the strip looks like without dial images.
    empty: RgbImage,
    pixels: RgbImage,
    /// Fitted dial images and their position in the tile, to redraw them on
    /// another background.
    dials: [Option<(RgbImage, u32, u32)>; ENCODER_COUNT],
}

impl StripState {
    fn new(background: Option<Arc<Background>>) -> Self {
        let panel = background.as_ref().map(|b| b.image().clone());
        let empty = empty_strip(panel.as_ref());
        Self {
            profile: None,
            background,
            frame: None,
            drawn_frame: None,
            revision: 0,
            panel,
            pixels: empty.clone(),
            empty,
            dials: Default::default(),
        }
    }

    fn set_panel(&mut self, panel: Option<RgbImage>) {
        self.empty = empty_strip(panel.as_ref());
        self.panel = panel;
        for dial in 0..ENCODER_COUNT {
            self.draw_dial(dial);
        }
    }

    /// Draws the frame that is on the deck, if that hasn't been done yet.
    fn draw_frame(&mut self) -> ImageResult<()> {
        if self.drawn_frame == self.frame {
            return Ok(());
        }
        if let Some(index) = self.frame
            && let Some(animation) = self.background.as_ref().and_then(|b| b.animation())
        {
            let panel = animation.frame(index)?;
            self.set_panel(Some(panel));
        }
        self.drawn_frame = self.frame;
        Ok(())
    }

    fn draw_dial(&mut self, dial: usize) {
        let (strip_width, height) = STRIP_SIZE;
        let width = strip_width / ENCODER_COUNT;
        let left = (dial * width) as u32;
        let mut tile = self
            .empty
            .view(left, 0, width as u32, height as u32)
            .to_image();
        if let Some((image, x, y)) = &self.dials[dial] {
            match &self.background {
                Some(background) if background.see_through => {
                    background::overlay_see_through(&mut tile, image, *x, *y);
                }
                _ => image::imageops::replace(&mut tile, image, i64::from(*x), i64::from(*y)),
            }
        }
        image::imageops::replace(&mut self.pixels, &tile, i64::from(left), 0);
    }
}

fn empty_strip(panel: Option<&RgbImage>) -> RgbImage {
    let (width, height) = STRIP_SIZE;
    match panel {
        Some(panel) => background::crop_strip(panel),
        None => RgbImage::new(width as u32, height as u32),
    }
}

impl StripCanvas {
    fn new(auto_crop: bool, backgrounds: Backgrounds, profile_file: Option<ProfileFile>) -> Self {
        let state = StripState::new(backgrounds.get(None));
        Self {
            auto_crop,
            backgrounds,
            profile_file,
            state: Mutex::new(state),
            background_changed: Notify::new(),
        }
    }

    pub fn depends_on_profile(&self) -> bool {
        self.profile_file.is_some()
    }

    fn see_through(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.background.as_ref().is_some_and(|b| b.see_through)
    }

    /// Everything on the background layer: the whole panel with a background,
    /// otherwise just the strip.
    fn frame(&self) -> ImageResult<DynamicImage> {
        let state = &mut *self.state.lock().unwrap();
        state.draw_frame()?;
        Ok(DynamicImage::ImageRgb8(match &state.panel {
            Some(panel) => background::with_strip(panel, &state.pixels),
            None => state.pixels.clone(),
        }))
    }

    pub fn background(&self) -> Option<Arc<Background>> {
        self.state.lock().unwrap().background.clone()
    }

    /// Waits until `set_profile` selects another background.
    pub async fn background_changed(&self) {
        self.background_changed.notified().await;
    }

    /// Prepares a frame of `background` for sending, with the dial images on it.
    /// Returns `None` if another background was selected in the meantime.
    pub fn animation_frame<'a>(
        &self,
        background: &Arc<Background>,
        animation: &Animation,
        index: usize,
        cache: &'a mut FrameCache,
    ) -> ImageResult<Option<&'a [u8]>> {
        let state = &mut *self.state.lock().unwrap();
        if !state
            .background
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, background))
        {
            return Ok(None);
        }
        state.frame = Some(index);
        cache.validate(state.revision);
        if cache.get(index).is_none() {
            state.draw_frame()?;
            if let Some(panel) = &state.panel {
                let image = background::with_strip(panel, &state.pixels);
                cache.insert(animation, index, &image)?;
            }
        }
        Ok(cache.get(index))
    }

    fn clear(&self) {
        let state = &mut *self.state.lock().unwrap();
        state.dials = Default::default();
        state.revision += 1;
        state.pixels.clone_from(&state.empty);
    }

    /// Selects the background of `profile`. Returns whether the profile changed,
    /// and whether the background did.
    fn set_profile(&self, profile: String) -> (bool, bool) {
        let state = &mut *self.state.lock().unwrap();
        if state.profile.as_ref() == Some(&profile) {
            return (false, false);
        }
        let background = self.backgrounds.get(Some(&profile));
        state.profile = Some(profile);
        let same = match (&state.background, &background) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (old, new) => old.is_none() && new.is_none(),
        };
        if !same {
            let panel = background.as_ref().map(|b| b.image().clone());
            state.background = background;
            state.frame = None;
            state.drawn_frame = None;
            state.set_panel(panel);
            self.background_changed.notify_one();
        }
        (true, !same)
    }

    async fn read_profile(&self) -> (bool, bool) {
        let Some(file) = &self.profile_file else {
            return (false, false);
        };
        match file.read().await {
            Some(profile) => self.set_profile(profile),
            None => (false, false),
        }
    }

    /// Follows the active profile. Returns whether the background changed.
    pub async fn refresh_profile(&self) -> bool {
        self.read_profile().await.1
    }

    /// OpenDeck clears the display just before it saves the new profile. Waiting
    /// for that avoids showing the old background in between.
    async fn wait_for_profile_switch(&self) {
        if !self.depends_on_profile() {
            return;
        }
        let switched = async {
            while !self.read_profile().await.0 {
                sleep(Duration::from_millis(10)).await;
            }
        };
        // `profile_task` catches a later save.
        let _ = timeout(PROFILE_SAVE_TIMEOUT, switched).await;
    }

    fn update(&self, dial: u8, image: Option<DynamicImage>) -> Result<DynamicImage, MirajazzError> {
        let dial = usize::from(dial);
        if dial >= ENCODER_COUNT {
            log::error!("Invalid dial position {dial}");
            return Err(MirajazzError::BadData);
        }

        let (strip_width, height) = STRIP_SIZE;
        let image = image.map(|image| {
            let image = if self.auto_crop {
                crop_padding(image)
            } else {
                image
            };
            let size = (strip_width / ENCODER_COUNT, height);
            let (image, x, y) = scale_to_fit(image, size, FilterType::CatmullRom);
            (image.into_rgb8(), x, y)
        });
        let state = &mut *self.state.lock().unwrap();
        state.draw_frame()?;
        state.dials[dial] = image;
        state.revision += 1;
        state.draw_dial(dial);
        Ok(DynamicImage::ImageRgb8(state.pixels.clone()))
    }

    async fn set_dial(
        &self,
        device: &Device,
        dial: u8,
        image: Option<DynamicImage>,
    ) -> Result<(), MirajazzError> {
        let image = self.update(dial, image)?;
        send_bgpic(device, image).await
    }
}

/// Draws the background again after sleep, in case the deck lost it, or for
/// another profile. Key images are on a layer above it and stay as they are.
pub async fn restore_background(device: &Device, strip: &StripCanvas) -> Result<(), MirajazzError> {
    if strip.state.lock().unwrap().background.is_none() {
        return Ok(());
    }
    send_bgpic(device, strip.frame()?).await
}

async fn clear_display(device: &Device, strip: Option<&StripCanvas>) -> Result<(), MirajazzError> {
    let frame = strip
        .map(|strip| {
            strip.clear();
            strip.frame()
        })
        .transpose()?;
    device.clear_all_button_images().await?;
    if let Some(frame) = frame {
        return send_bgpic(device, frame).await;
    }
    device.flush().await
}

async fn send_bgpic(device: &Device, image: DynamicImage) -> Result<(), MirajazzError> {
    let size = (image.width() as usize, image.height() as usize);
    let jpeg = convert_image_with_format(image_format(size), image).await?;
    send_bgpic_jpeg(device, size, &jpeg).await
}

/// Draws on the background layer, below the key images. The panel is mounted
/// upside down, so its origin is the bottom right corner: an 800x130 image
/// covers the touch strip and an 800x480 image everything.
pub async fn send_bgpic_jpeg(
    device: &Device,
    (width, height): (usize, usize),
    jpeg: &[u8],
) -> Result<(), MirajazzError> {
    let len = u32::try_from(jpeg.len()).map_err(|_| MirajazzError::BadData)?;
    let mut report = b"\0CRT\0\0BGPIC".to_vec();
    report.extend_from_slice(&len.to_be_bytes());
    // BGPIC encodes x, y, width and height as big-endian u16s, then 0 and the layer.
    for value in [0, 0, width as u16, height as u16] {
        report.extend_from_slice(&value.to_be_bytes());
    }
    report.extend_from_slice(&[0, 0]);
    device.write_extended_data(&mut report).await?;

    // The device uses 1024-byte HID payloads after the report ID.
    for chunk in jpeg.chunks(1024) {
        report[1..1 + chunk.len()].copy_from_slice(chunk);
        report[1 + chunk.len()..].fill(0);
        device.write_data(&report).await?;
    }

    device
        .write_extended_data(&mut b"\0CRT\0\0STP".to_vec())
        .await
}

/// Remove matching dark margins around the artwork while preserving its aspect ratio.
fn crop_padding(image: DynamicImage) -> DynamicImage {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return image;
    }

    let rgb = image.to_rgb8();
    let level = |x, y| {
        let [red, green, blue] = rgb.get_pixel(x, y).0;
        red.max(green).max(blue)
    };
    let horizontal = matching_padding(width, height, level);
    let content_width = width - 2 * horizontal;
    let vertical = matching_padding(height, content_width, |y, x| level(x + horizontal, y));
    if horizontal == 0 && vertical == 0 {
        return image;
    }
    image.crop_imm(horizontal, vertical, content_width, height - 2 * vertical)
}

/// Find equal margins on one axis, with a sustained image edge just inside each margin.
fn matching_padding(length: u32, line_length: u32, level: impl Fn(u32, u32) -> u8) -> u32 {
    // Allow faint JPEG noise in a margin while rejecting bright details and dark gradients.
    let is_padding = |&position: &u32| {
        let (peak, sum) = (0..line_length)
            .map(|sample| level(position, sample))
            .fold((0, 0u64), |(peak, sum), value| {
                (peak.max(value), sum + u64::from(value))
            });
        peak <= 24 && sum <= 8 * u64::from(line_length)
    };
    let start = (0..length).take_while(is_padding).count() as u32;
    let end = (start..length).rev().take_while(is_padding).count() as u32;
    let content_length = length - start - end;
    let padding = start.min(end);
    if padding < length.div_ceil(20)
        || start.abs_diff(end) > length.div_ceil(50)
        || content_length < length.min(line_length).saturating_mul(2).div_ceil(3)
    {
        return 0;
    }

    // A lone label or unframed progress bar rarely has a long edge on both sides.
    let edge_depth = line_length.div_ceil(20).min(content_length / 2);
    let has_edge = |positions: std::ops::Range<u32>| {
        let samples = (0..line_length)
            .filter(|&sample| {
                positions
                    .clone()
                    .any(|position| level(position, sample) > 24)
            })
            .count() as u32;
        samples >= line_length.saturating_mul(2).div_ceil(3)
    };
    if has_edge(start..start + edge_depth) && has_edge(length - end - edge_depth..length - end) {
        padding
    } else {
        0
    }
}

/// Scales `image` to fit inside `size` preserving aspect ratio. Also returns
/// the position that centres it.
fn scale_to_fit(
    image: DynamicImage,
    size: (usize, usize),
    filter: FilterType,
) -> (DynamicImage, u32, u32) {
    let (ws, hs) = (size.0 as u32, size.1 as u32);
    let (w, h) = image.dimensions();
    if w == ws && h == hs {
        return (image, 0, 0);
    }
    let scale = (ws as f32 / w as f32).min(hs as f32 / h as f32);
    let nw = ((w as f32 * scale).round() as u32).clamp(1, ws);
    let nh = ((h as f32 * scale).round() as u32).clamp(1, hs);
    let image = image.resize_exact(nw, nh, filter);
    (image, (ws - nw) / 2, (hs - nh) / 2)
}

/// Fit `image` inside `size` preserving aspect ratio, with black padding.
/// `set_button_image` stretches into the panel format, which distorts images
/// whose aspect differs (e.g. OpenDeck's 200x100 dial image on the 176x112
/// touch strip); pre-fitting here keeps shapes intact at the cost of small
/// letterbox bars.
fn fit_into(image: DynamicImage, size: (usize, usize), filter: FilterType) -> DynamicImage {
    let (fitted, x, y) = scale_to_fit(image, size, filter);
    let mut canvas = RgbImage::new(size.0 as u32, size.1 as u32);
    image::imageops::replace(&mut canvas, &fitted.into_rgb8(), i64::from(x), i64::from(y));
    DynamicImage::ImageRgb8(canvas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::tests::write_gif;
    use image::Rgb;
    use std::collections::HashMap;

    fn canvas(auto_crop: bool, background: Option<Background>) -> StripCanvas {
        let see_through = background.as_ref().is_some_and(|b| b.see_through);
        let backgrounds = Backgrounds::new(background, HashMap::new(), see_through);
        StripCanvas::new(auto_crop, backgrounds, None)
    }

    #[test]
    fn full_strip_preserves_the_whole_dial_image() {
        let background = Rgb([0, 0, 255]);
        let edge = Rgb([255, 0, 0]);
        let image = RgbImage::from_fn(200, 100, |x, y| {
            if x == 0 || x == 199 || y == 0 || y == 99 {
                edge
            } else {
                background
            }
        });
        let (height, top) = (130, 15);
        let strip = canvas(true, None);
        let frame = strip
            .update(1, Some(DynamicImage::ImageRgb8(image.clone())))
            .unwrap()
            .into_rgb8();

        assert_eq!(frame.dimensions(), (800, height));
        assert_eq!(frame.view(200, top, 200, 100).to_image(), image);
        for (x, y) in [(200, top - 1), (399, top + 100), (199, 64), (400, 64)] {
            assert_eq!(frame.get_pixel(x, y), &Rgb([0, 0, 0]));
        }
    }

    #[test]
    fn full_strip_scales_padded_square_to_fill_height() {
        // OpenDeck's fallback path centres an icon of up to 72x72 in its 200x100 canvas.
        let image = RgbImage::from_fn(200, 100, |x, y| {
            if (64..136).contains(&x) && (14..86).contains(&y) {
                Rgb([200, 100, 50])
            } else {
                Rgb([0, 0, 0])
            }
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image)
            .unwrap();
        let image = load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();

        let strip = canvas(true, None);
        let frame = strip.update(0, Some(image)).unwrap().into_rgb8();

        // A side-only crop leaves the icon about 92 rows tall. Check near both edges.
        assert!(frame.get_pixel(100, 5)[0] > 128);
        assert!(frame.get_pixel(100, 122)[0] > 128);
    }

    #[test]
    fn auto_crop_preserves_progress_bar_lengths() {
        let strip = canvas(true, None);
        for bar_width in [20, 80] {
            let bar = Rgb([200, 100, 50]);
            let image = RgbImage::from_fn(200, 100, |x, y| {
                if (100 - bar_width / 2..100 + bar_width / 2).contains(&x) && (42..58).contains(&y)
                {
                    bar
                } else {
                    Rgb([0, 0, 0])
                }
            });
            let frame = strip
                .update(0, Some(DynamicImage::ImageRgb8(image.clone())))
                .unwrap()
                .into_rgb8();
            assert_eq!(frame.view(0, 15, 200, 100).to_image(), image);
        }
    }

    #[test]
    fn disabling_auto_crop_preserves_padding() {
        let image = RgbImage::from_fn(200, 100, |x, _| {
            if (50..150).contains(&x) {
                Rgb([200, 100, 50])
            } else {
                Rgb([0, 0, 0])
            }
        });
        let strip = canvas(false, None);
        let frame = strip
            .update(0, Some(DynamicImage::ImageRgb8(image.clone())))
            .unwrap()
            .into_rgb8();
        assert_eq!(frame.view(0, 15, 200, 100).to_image(), image);
    }

    /// Green above the touch strip, blue behind it.
    fn background(see_through: bool) -> Option<Background> {
        let image = RgbImage::from_fn(800, 480, |_, y| if y < 350 { ABOVE } else { BEHIND });
        Some(Background::new(DynamicImage::ImageRgb8(image), see_through))
    }

    const ABOVE: Rgb<u8> = Rgb([0, 200, 0]);
    const BEHIND: Rgb<u8> = Rgb([0, 0, 200]);

    /// A dial image with a red square in the middle.
    fn dial_image() -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(200, 100, |x, y| {
            if (75..125).contains(&x) && (25..75).contains(&y) {
                Rgb([200, 0, 0])
            } else {
                Rgb([0, 0, 0])
            }
        }))
    }

    #[test]
    fn background_shows_around_dial_images_and_on_empty_dials() {
        for (see_through, around_square) in [(false, Rgb([0, 0, 0])), (true, BEHIND)] {
            let strip = canvas(false, background(see_through));
            let frame = strip.update(1, Some(dial_image())).unwrap().into_rgb8();
            assert_eq!(frame.dimensions(), (800, 130));
            assert_eq!(frame.get_pixel(300, 65), &Rgb([200, 0, 0]));
            assert_eq!(frame.get_pixel(210, 65), &around_square);
            // Above the 200x100 image, and on the dials next to it.
            for (x, y) in [(300, 5), (199, 65), (400, 65)] {
                assert_eq!(frame.get_pixel(x, y), &BEHIND);
            }

            let frame = strip.update(1, None).unwrap().into_rgb8();
            assert!(frame.pixels().all(|pixel| pixel == &BEHIND));
        }
    }

    #[test]
    fn full_frame_keeps_dial_images_until_cleared() {
        let strip = canvas(false, background(true));
        strip.update(0, Some(dial_image())).unwrap();
        // Sent after waking up, when OpenDeck doesn't send the images again.
        let frame = strip.frame().unwrap().into_rgb8();
        assert_eq!(frame.dimensions(), (800, 480));
        assert_eq!(frame.get_pixel(100, 349), &ABOVE);
        assert_eq!(frame.get_pixel(100, 350), &BEHIND);
        assert_eq!(frame.get_pixel(100, 415), &Rgb([200, 0, 0]));

        // OpenDeck clears the display when switching profiles.
        strip.clear();
        assert_eq!(
            strip.frame().unwrap().into_rgb8().get_pixel(100, 415),
            &BEHIND
        );
    }

    #[test]
    fn without_a_background_only_the_black_strip_is_sent() {
        let strip = canvas(false, None);
        strip.update(0, Some(dial_image())).unwrap();
        strip.clear();
        let frame = strip.frame().unwrap().into_rgb8();
        assert_eq!(frame.dimensions(), (800, 130));
        assert!(frame.pixels().all(|pixel| pixel == &Rgb([0, 0, 0])));
    }

    fn plain(color: Rgb<u8>) -> Background {
        let image = RgbImage::from_pixel(800, 480, color);
        Background::new(DynamicImage::ImageRgb8(image), true)
    }

    #[test]
    fn profile_switch_redraws_dial_images_on_the_new_background() {
        let profiles = HashMap::from([("Second".to_owned(), plain(ABOVE))]);
        let backgrounds = Backgrounds::new(Some(plain(BEHIND)), profiles, true);
        let strip = StripCanvas::new(false, backgrounds, None);
        strip.update(0, Some(dial_image())).unwrap();

        // The first profile uses the default, which is already shown.
        for (profile, result, color) in [
            ("Default", (true, false), BEHIND),
            ("Second", (true, true), ABOVE),
            ("Second", (false, false), ABOVE),
            ("Third", (true, true), BEHIND),
        ] {
            assert_eq!(strip.set_profile(profile.to_owned()), result);
            let frame = strip.frame().unwrap().into_rgb8();
            for (x, y) in [(400, 100), (10, 415), (700, 415)] {
                assert_eq!(frame.get_pixel(x, y), &color, "{profile}");
            }
            assert_eq!(frame.get_pixel(100, 415), &Rgb([200, 0, 0]));
        }
    }

    #[test]
    fn profiles_without_an_image_are_black_if_there_is_no_default() {
        let profiles = HashMap::from([("Second".to_owned(), plain(ABOVE))]);
        let strip = StripCanvas::new(false, Backgrounds::new(None, profiles, true), None);
        strip.set_profile("Second".to_owned());
        assert_eq!(strip.set_profile("Default".to_owned()), (true, true));
        let frame = strip.frame().unwrap().into_rgb8();
        // The whole panel, to cover the other profile's image.
        assert_eq!(frame.dimensions(), (800, 480));
        assert!(frame.pixels().all(|pixel| pixel == &Rgb([0, 0, 0])));
    }

    #[tokio::test]
    async fn clearing_waits_for_the_new_profile() {
        let folder = std::env::temp_dir().join(format!("n4pro-switch-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("vp-1.json");
        std::fs::write(&path, r#"{"selected_profile":"Default"}"#).unwrap();

        let profiles = HashMap::from([("Second".to_owned(), plain(ABOVE))]);
        let backgrounds = Backgrounds::new(Some(plain(BEHIND)), profiles, true);
        let file = ProfileFile::in_folder(&folder, "vp-1");
        let strip = StripCanvas::new(false, backgrounds, Some(file));
        assert!(!strip.refresh_profile().await);

        // Nothing switched, so this gives up.
        strip.wait_for_profile_switch().await;
        assert_eq!(strip.frame().unwrap().into_rgb8().get_pixel(0, 0), &BEHIND);

        tokio::join!(strip.wait_for_profile_switch(), async {
            sleep(Duration::from_millis(30)).await;
            std::fs::write(&path, r#"{"selected_profile":"Second"}"#).unwrap();
        });
        assert_eq!(strip.frame().unwrap().into_rgb8().get_pixel(0, 0), &ABOVE);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn animation_frames_include_dial_images() {
        let path = write_gif("strip", &[(ABOVE, 100), (BEHIND, 100)]);
        let backgrounds = Backgrounds::from_config(&config::Config {
            background: Some(path.clone()),
            background_see_through: true,
            ..Default::default()
        });
        let strip = StripCanvas::new(false, backgrounds, None);
        let background = strip.background().unwrap();
        let animation = background.animation().unwrap();
        animation.load();
        std::fs::remove_file(path).unwrap();

        let close = |pixel: &Rgb<u8>, color: Rgb<u8>| {
            pixel.0.iter().zip(color.0).all(|(a, b)| a.abs_diff(b) < 12)
        };
        let red = Rgb([200, 0, 0]);
        let mut cache = FrameCache::default();
        let mut check = |index, below, dial| {
            let jpeg = strip
                .animation_frame(&background, animation, index, &mut cache)
                .unwrap()
                .unwrap();
            // Frames are sent upside down.
            let frame = image::load_from_memory(jpeg)
                .unwrap()
                .rotate180()
                .into_rgb8();
            for (x, y, color) in [(400, 100, below), (10, 415, below), (100, 415, dial)] {
                let pixel = frame.get_pixel(x, y);
                assert!(close(pixel, color), "{index}: {pixel:?} at {x},{y}");
            }
        };
        check(0, ABOVE, ABOVE);
        check(1, BEHIND, BEHIND);
        // A dial image is drawn on the frame that is on the deck, also if that was cached.
        check(0, ABOVE, ABOVE);
        let update = strip.update(0, Some(dial_image())).unwrap().into_rgb8();
        assert!(close(update.get_pixel(10, 65), ABOVE));
        check(1, BEHIND, red);
        check(0, ABOVE, red);
        strip.clear();
        check(1, BEHIND, BEHIND);
    }

    #[test]
    fn frames_of_another_background_are_not_sent() {
        let path = write_gif("switch", &[(ABOVE, 100), (ABOVE, 100)]);
        let animation = Animation::open(&path, 20).unwrap().unwrap();
        animation.load();
        std::fs::remove_file(&path).unwrap();

        let profiles = HashMap::from([("Second".to_owned(), plain(BEHIND))]);
        let backgrounds = Backgrounds::new(Some(plain(ABOVE)), profiles, true);
        let strip = StripCanvas::new(false, backgrounds, None);
        let old = strip.background().unwrap();
        strip.set_profile("Second".to_owned());
        let mut cache = FrameCache::default();
        let frame = strip.animation_frame(&old, &animation, 0, &mut cache);
        assert!(frame.unwrap().is_none());
        let frame = strip.frame().unwrap().into_rgb8();
        assert_eq!(frame.get_pixel(0, 0), &BEHIND);
    }
}
