use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use mirajazz::{device::Device, error::MirajazzError, state::DeviceStateReader};
use openaction::global_events::SetImageEvent;
use tokio::{
    sync::Mutex,
    task::{block_in_place, spawn_blocking},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

use crate::{
    animation::{Animation, FrameCache, LOAD_INTERVAL},
    device::{StripCanvas, handle_set_image, restore_background, send_bgpic_jpeg},
    mappings::{PANEL_SIZE, VSD_N4_PRO_PID, VSDINSIDE_VID},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PowerState {
    Awake,
    Sleeping,
}

/// Serializes power transitions with commands that could wake the device.
pub struct ManagedDevice<D = Device> {
    device: D,
    power: Mutex<PowerState>,
    cancel: CancellationToken,
    strip: Option<StripCanvas>,
}

impl<D> ManagedDevice<D> {
    pub fn new(device: D, cancel: CancellationToken, strip: Option<StripCanvas>) -> Self {
        Self {
            device,
            power: Mutex::new(PowerState::Awake),
            cancel,
            strip,
        }
    }

    pub async fn with_awake_device(
        &self,
        operation: impl for<'a> AsyncFnOnce(&'a D) -> Result<(), MirajazzError>,
    ) -> Result<(), MirajazzError> {
        self.with_device(false, operation).await
    }

    async fn with_device(
        &self,
        allow_sleeping: bool,
        operation: impl for<'a> AsyncFnOnce(&'a D) -> Result<(), MirajazzError>,
    ) -> Result<(), MirajazzError> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(()),
            result = async {
                let power = self.power.lock().await;
                if *power == PowerState::Awake || allow_sleeping {
                    operation(&self.device).await?;
                }
                Ok(())
            } => result,
        }
    }

    async fn set_power(
        &self,
        power: PowerState,
        operation: impl for<'a> AsyncFnOnce(&'a D) -> Result<(), MirajazzError>,
    ) -> Result<(), MirajazzError> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(()),
            result = async {
                let mut current = self.power.lock().await;
                operation(&self.device).await?;
                *current = power;
                Ok(())
            } => result,
        }
    }

    /// Reports an operation error, cancelling this device on fatal errors.
    pub fn handle_error(&self, id: &str, err: MirajazzError) -> bool {
        log::error!("Device {id} error: {err}");
        if matches!(err, MirajazzError::ImageError(_) | MirajazzError::BadData) {
            return true;
        }
        self.cancel.cancel();
        false
    }
}

impl ManagedDevice {
    pub async fn keep_alive(&self) -> Result<(), MirajazzError> {
        // On this firmware, receiving CONNECT feeds the watchdog without
        // waking the panel. Keep it running through HAN sleep (issue #33).
        let allow_sleeping = self.device.vid == VSDINSIDE_VID
            && self.device.pid == VSD_N4_PRO_PID
            && self.device.firmware_version.as_deref() == Some("V4.VSD N4 Pro.02.010");

        self.with_device(allow_sleeping, async |device| device.keep_alive().await)
            .await
    }

    pub async fn set_image(&self, event: SetImageEvent) -> Result<(), MirajazzError> {
        self.with_awake_device(async |device| {
            handle_set_image(device, event, self.strip.as_ref()).await
        })
        .await
    }

    pub fn depends_on_profile(&self) -> bool {
        self.strip
            .as_ref()
            .is_some_and(StripCanvas::depends_on_profile)
    }

    /// Shows the background of the active profile if it changed.
    pub async fn refresh_profile(&self) -> Result<(), MirajazzError> {
        let Some(strip) = &self.strip else {
            return Ok(());
        };
        self.with_awake_device(async |device| {
            if strip.refresh_profile().await {
                restore_background(device, strip).await?;
            }
            Ok(())
        })
        .await
    }

    /// Plays animated backgrounds, following profile changes. Only returns errors.
    pub async fn animate(&self) -> Result<(), MirajazzError> {
        let Some(strip) = &self.strip else {
            return std::future::pending().await;
        };
        loop {
            let Some(background) = strip.background() else {
                strip.background_changed().await;
                continue;
            };
            let Some(animation) = background.animation() else {
                strip.background_changed().await;
                continue;
            };
            let loading = background.clone();
            // Does nothing if it has been loaded before.
            spawn_blocking(move || loading.animation().map(Animation::load));

            let mut cache = FrameCache::default();
            let mut start = None;
            let mut shown = None;
            loop {
                // Late frames are dropped, because this only depends on the time.
                let elapsed = start.map_or(Duration::ZERO, |start: Instant| start.elapsed());
                let position = animation.position(elapsed);
                let wait = position.map_or(LOAD_INTERVAL, |(_, left)| left);
                let next = Instant::now() + wait;
                if let Some((index, _)) = position
                    && shown != Some(index)
                {
                    start.get_or_insert_with(Instant::now);
                    shown = Some(index);
                    self.with_awake_device(async |device| {
                        let jpeg = block_in_place(|| {
                            strip.animation_frame(&background, animation, index, &mut cache)
                        })?;
                        match jpeg {
                            Some(jpeg) => send_bgpic_jpeg(device, PANEL_SIZE, jpeg).await,
                            None => Ok(()),
                        }
                    })
                    .await?;
                }
                tokio::select! {
                    biased;
                    _ = strip.background_changed() => break,
                    _ = sleep(next.saturating_duration_since(Instant::now())) => {},
                }
            }
        }
    }

    pub async fn set_brightness(&self, brightness: u8) -> Result<(), MirajazzError> {
        // LIG 0 leaves these panels lit. HAN sleeps them; nonzero LIG wakes them.
        if brightness == 0 {
            self.set_power(PowerState::Sleeping, async |device| device.sleep().await)
                .await
        } else {
            let was_sleeping = *self.power.lock().await == PowerState::Sleeping;
            self.set_power(PowerState::Awake, async |device| {
                device.set_brightness(brightness).await?;
                if was_sleeping && let Some(strip) = &self.strip {
                    // The profile can change while the deck sleeps.
                    strip.refresh_profile().await;
                    restore_background(device, strip).await?;
                }
                Ok(())
            })
            .await
        }
    }

    pub fn get_reader(&self) -> Arc<DeviceStateReader> {
        self.device.get_reader(crate::inputs::process_input)
    }

    pub async fn shutdown(&self) -> Result<(), MirajazzError> {
        let _power = self.power.lock().await;
        self.device.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::poll_once;
    use std::pin::pin;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancellation_releases_inflight_and_queued_commands() {
        let cancel = CancellationToken::new();
        let device = ManagedDevice::new((), cancel.clone(), None);
        let mut inflight = pin!(device.with_awake_device(async |_| {
            std::future::pending::<Result<(), MirajazzError>>().await
        }));
        assert!(poll_once(inflight.as_mut()).await.is_none());
        let mut queued = pin!(device.with_awake_device(async |_| {
            panic!("queued I/O must not start after cancellation");
        }));
        assert!(poll_once(queued.as_mut()).await.is_none());

        cancel.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            inflight.await.unwrap();
            queued.await.unwrap();
        })
        .await
        .expect("dead HID I/O must not block event dispatch or shutdown");
        assert!(device.power.try_lock().is_ok());
    }

    #[tokio::test]
    async fn sleep_waits_for_inflight_command_and_blocks_queued_commands() {
        let device = ManagedDevice::new(Mutex::new(Vec::new()), CancellationToken::new(), None);
        let (finish, finished) = oneshot::channel();
        let mut command = pin!(device.with_awake_device(async |events| {
            events.lock().await.push("keepalive started");
            finished.await.unwrap();
            events.lock().await.push("keepalive finished");
            Ok(())
        }));
        assert!(poll_once(command.as_mut()).await.is_none());

        let mut sleep = pin!(device.set_power(PowerState::Sleeping, async |events| {
            events.lock().await.push("sleep");
            Ok(())
        }));
        assert!(poll_once(sleep.as_mut()).await.is_none());
        let mut queued = pin!(device.with_awake_device(async |events| {
            events.lock().await.push("unexpected command");
            Ok(())
        }));
        assert!(poll_once(queued.as_mut()).await.is_none());

        let mut sleep_keepalive = pin!(device.with_device(true, async |events| {
            events.lock().await.push("sleep keepalive");
            Ok(())
        }));
        assert!(poll_once(sleep_keepalive.as_mut()).await.is_none());

        finish.send(()).unwrap();
        command.await.unwrap();
        sleep.await.unwrap();
        queued.await.unwrap();
        sleep_keepalive.await.unwrap();
        assert_eq!(
            *device.device.lock().await,
            [
                "keepalive started",
                "keepalive finished",
                "sleep",
                "sleep keepalive"
            ]
        );
    }
}
