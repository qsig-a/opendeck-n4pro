use std::time::Instant;

use mirajazz::{
    error::MirajazzError,
    state::{DeviceStateReader, DeviceStateUpdate},
    types::DeviceInput,
};

use crate::{
    mappings::{ENCODER_COUNT, KEY_COUNT},
    touch::{Touch, TouchTracker},
};

#[derive(Debug)]
pub enum InputEvent {
    Device(DeviceStateUpdate),
    Touch(Touch),
}

pub fn process_input(input: u8, state: u8) -> Result<DeviceInput, MirajazzError> {
    log::debug!("Processing input: {input}=0x{input:02x}=0b{input:08b}, {state}");

    match input {
        (1..=10) => read_button_press(input, state),
        0xa0 | 0xa1 | 0x50 | 0x51 | 0x90 | 0x91 | 0x70 | 0x71 => read_encoder_value(input),
        0x37 | 0x35 | 0x33 | 0x36 => read_encoder_press(input),
        _ => Err(MirajazzError::BadData),
    }
}

fn process_report(
    report: &[u8],
    protocol_version: usize,
    supports_key_release: bool,
) -> Result<DeviceInput, MirajazzError> {
    if protocol_version > 0 && !report.starts_with(b"ACK") {
        return Ok(DeviceInput::NoData);
    }

    let Some([input, state, ..]) = report.get(9..) else {
        return Err(MirajazzError::BadData);
    };
    process_input(*input, if supports_key_release { *state } else { 1 })
}

pub async fn read_updates(
    reader: &DeviceStateReader,
    touch: &mut TouchTracker,
) -> Result<Vec<InputEvent>, MirajazzError> {
    use DeviceStateUpdate::*;

    // Mirajazz's input callback only receives bytes 9 and 10. Touch reports
    // also carry coordinates, so decode the full report here.
    let report = reader.raw_read_data(512).await?;
    if let Some(gesture) = touch.process(&report, Instant::now()) {
        return Ok(gesture.into_iter().map(InputEvent::Touch).collect());
    }
    let input = process_report(
        &report,
        reader.protocol_version,
        reader.supports_both_keypress_states,
    )?;
    let mut state = reader.states.lock().await;
    let updates: Vec<_> = match input {
        DeviceInput::ButtonStateChange(buttons) => press_updates(
            &mut state.buttons,
            buttons,
            reader.supports_both_keypress_states,
            ButtonDown,
            ButtonUp,
        ),
        DeviceInput::EncoderStateChange(encoders) => press_updates(
            &mut state.encoders,
            encoders,
            reader.supports_both_encoder_states,
            EncoderDown,
            EncoderUp,
        ),
        DeviceInput::EncoderTwist(values) => values
            .into_iter()
            .enumerate()
            .filter(|&(_, ticks)| ticks != 0)
            .map(|(index, ticks)| EncoderTwist(index as u8, ticks))
            .collect(),
        DeviceInput::NoData => Vec::new(),
    };
    Ok(updates.into_iter().map(InputEvent::Device).collect())
}

fn press_updates(
    previous: &mut Vec<bool>,
    current: Vec<bool>,
    reports_releases: bool,
    down: fn(u8) -> DeviceStateUpdate,
    up: fn(u8) -> DeviceStateUpdate,
) -> Vec<DeviceStateUpdate> {
    let mut updates = Vec::new();
    for (index, (&pressed, &was_pressed)) in current.iter().zip(previous.iter()).enumerate() {
        let index = index as u8;
        if reports_releases {
            match (pressed, was_pressed) {
                (true, false) => updates.push(down(index)),
                (false, true) => updates.push(up(index)),
                _ => {}
            }
        } else if pressed {
            updates.extend([down(index), up(index)]);
        }
    }
    *previous = current;
    updates
}

fn read_button_states(states: &[u8]) -> Vec<bool> {
    let mut bools = vec![];

    for i in 0..KEY_COUNT {
        bools.push(states[i + 1] != 0);
    }

    bools
}

fn read_button_press(input: u8, state: u8) -> Result<DeviceInput, MirajazzError> {
    let mut button_states = vec![0x01];
    button_states.extend(vec![0u8; KEY_COUNT + 1]);

    if input == 0 {
        return Ok(DeviceInput::ButtonStateChange(read_button_states(
            &button_states,
        )));
    }

    let pressed_index: usize = match input {
        (1..=10) => input as usize,
        // Three buttons without displays
        0x00 => 11,
        0x41 => 12,
        0x42 => 13,
        0x43 => 14,
        0x38 => 15,
        _ => return Err(MirajazzError::BadData),
    };
    if pressed_index >= 11 {
        button_states[pressed_index] = 1;
    } else {
        button_states[pressed_index] = state;
    }

    Ok(DeviceInput::ButtonStateChange(read_button_states(
        &button_states,
    )))
}

fn read_encoder_value(input: u8) -> Result<DeviceInput, MirajazzError> {
    let mut encoder_values = vec![0i8; ENCODER_COUNT];

    let (encoder, value): (usize, i8) = match input {
        // Encoder 1 (left most)
        0xa0 => (0, -1),
        0xa1 => (0, 1),
        // Encoder 2
        0x50 => (1, -1),
        0x51 => (1, 1),
        // Encoder 3
        0x90 => (2, -1),
        0x91 => (2, 1),
        // Encoder 4 (right most)
        0x70 => (3, -1),
        0x71 => (3, 1),
        _ => return Err(MirajazzError::BadData),
    };

    encoder_values[encoder] = value;
    Ok(DeviceInput::EncoderTwist(encoder_values))
}

fn read_encoder_press(input: u8) -> Result<DeviceInput, MirajazzError> {
    let mut encoder_states = vec![false; ENCODER_COUNT];

    let encoder: usize = match input {
        0x37 => 0, // Left most
        0x35 => 1,
        0x33 => 2,
        0x36 => 3, // Right most
        _ => return Err(MirajazzError::BadData),
    };

    encoder_states[encoder] = true;
    Ok(DeviceInput::EncoderStateChange(encoder_states))
}
