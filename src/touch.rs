//! Turns the touch strip's raw reports into taps and swipes.

use std::time::{Duration, Instant};

use crate::mappings::ENCODER_COUNT;

/// OpenDeck expects tap positions inside a 200x100 image per dial.
const DIAL_WIDTH: u16 = 200;
const DIAL_HEIGHT: u16 = 100;
/// The 200x100 dial images are centred on the 130 px tall strip.
const DIAL_TOP: u16 = 15;
const HOLD_AFTER: Duration = Duration::from_millis(500);
/// A swipe that moved less than this is a finger resting on the strip.
const MIN_SWIPE: u16 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swipe {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    Tap {
        dial: u8,
        x: u16,
        y: u16,
        hold: bool,
    },
    Swipe(Swipe),
}

#[derive(Debug)]
struct Contact {
    since: Instant,
    start_x: u16,
    last: Option<(u16, u16)>,
    samples: usize,
}

/// Follows one finger from touch-down to release.
#[derive(Debug, Default)]
pub struct TouchTracker {
    contact: Option<Contact>,
}

impl TouchTracker {
    /// Returns `None` if the report isn't about the touch strip, otherwise the
    /// gesture it completed, if any.
    pub fn process(&mut self, report: &[u8], now: Instant) -> Option<Option<Touch>> {
        let word = |at: usize| Some(u16::from_be_bytes([*report.get(at)?, *report.get(at + 1)?]));

        // Position samples while a finger is on the strip: X, then Y.
        if report.starts_with(b"ACK\0ARX\0") {
            if let (Some(contact), Some(x), Some(y)) = (&mut self.contact, word(10), word(12)) {
                contact.last = Some((x, y));
                contact.samples += 1;
            }
            return Some(None);
        }
        if !report.starts_with(b"ACK\0\0OK\0\0") {
            return None;
        }

        let (code, state, x) = (*report.get(9)?, *report.get(10)?, word(11)?);
        match (code, state) {
            (0, 1) => {
                self.contact = Some(Contact {
                    since: now,
                    start_x: x,
                    last: None,
                    samples: 0,
                });
                Some(None)
            }
            // Some firmware sends only the starting X on release. The gaps
            // between the touch segments don't belong to any dial.
            (0, _) => {
                let contact = self.contact.take();
                let padding = report.get(13..).unwrap_or_default();
                let dial = [5..=181, 204..=380, 403..=579, 602..=778]
                    .iter()
                    .position(|range| range.contains(&x))
                    .filter(|_| state == 0 && padding.iter().all(|&byte| byte == 0));
                Some(dial.map(|dial| tap(dial as u8, x, contact, now)))
            }
            (0x40..=0x43, _) => Some(Some(tap(code - 0x40, x, self.contact.take(), now))),
            (0x38 | 0x39, _) => {
                let contact = self.contact.take();
                // The firmware also reports swipes for a finger that rests on
                // the strip. A fast swipe may end before there are samples to
                // judge it by, so trust the firmware then.
                if let Some(Contact {
                    start_x,
                    last: Some((last_x, _)),
                    samples: 2..,
                    ..
                }) = contact
                    && last_x.abs_diff(start_x) < MIN_SWIPE
                {
                    let dial = (start_x / DIAL_WIDTH).min(ENCODER_COUNT as u16 - 1) as u8;
                    return Some(Some(tap(dial, start_x, contact, now)));
                }
                Some(Some(Touch::Swipe(if code == 0x38 {
                    Swipe::Right
                } else {
                    Swipe::Left
                })))
            }
            _ => None,
        }
    }
}

fn tap(dial: u8, x: u16, contact: Option<Contact>, now: Instant) -> Touch {
    // Quick taps can end before the first sample, which leaves Y unknown.
    let y = contact
        .as_ref()
        .and_then(|contact| contact.last)
        .map_or(DIAL_HEIGHT / 2, |(_, y)| {
            y.saturating_sub(DIAL_TOP).min(DIAL_HEIGHT - 1)
        });
    Touch::Tap {
        dial,
        x: x.saturating_sub(u16::from(dial) * DIAL_WIDTH)
            .min(DIAL_WIDTH - 1),
        y,
        hold: contact.is_some_and(|contact| now.duration_since(contact.since) >= HOLD_AFTER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(code: u8, state: u8, x: u16) -> Vec<u8> {
        let mut report = b"ACK\0\0OK\0\0".to_vec();
        report.extend([code, state]);
        report.extend(x.to_be_bytes());
        report.extend([0; 3]);
        report
    }

    fn sample(x: u16, y: u16) -> Vec<u8> {
        let mut report = b"ACK\0ARX\0\0\0".to_vec();
        report.extend(x.to_be_bytes());
        report.extend(y.to_be_bytes());
        report.extend([0; 2]);
        report
    }

    /// Feeds reports 35 ms apart, like the device does, and returns the last result.
    fn run(reports: &[Vec<u8>]) -> Option<Touch> {
        let start = Instant::now();
        let mut tracker = TouchTracker::default();
        let mut result = None;
        for (index, report) in reports.iter().enumerate() {
            assert_eq!(result, None, "gesture completed before the release");
            result = tracker
                .process(report, start + Duration::from_millis(35) * index as u32)
                .expect("touch report was not recognised");
        }
        result
    }

    // The X and Y values below are from reports captured on V4.VSD N4 Pro.02.010.

    #[test]
    fn swipes_follow_the_finger() {
        let left = [
            event(0, 1, 0x1e6),
            sample(0x1ba, 0x28),
            sample(0x163, 0x23),
            sample(0x114, 0x25),
            event(0x39, 0, 0),
        ];
        assert_eq!(run(&left), Some(Touch::Swipe(Swipe::Left)));

        let right = [
            event(0, 1, 0xec),
            sample(0x11a, 0x3c),
            sample(0x186, 0x3d),
            sample(0x1ef, 0x43),
            event(0x38, 0, 0),
        ];
        assert_eq!(run(&right), Some(Touch::Swipe(Swipe::Right)));

        let fast = [event(0, 1, 0xec), event(0x38, 0, 0)];
        assert_eq!(run(&fast), Some(Touch::Swipe(Swipe::Right)));
    }

    #[test]
    fn resting_finger_is_a_tap_not_a_swipe() {
        let reports = [
            event(0, 1, 0x2be),
            sample(0x2be, 0x40),
            sample(0x2be, 0x40),
            sample(0x2be, 0x40),
            sample(0x2be, 0x46),
            sample(0x2be, 0x4a),
            event(0x38, 0, 0),
        ];
        assert_eq!(
            run(&reports),
            Some(Touch::Tap {
                dial: 3,
                x: 102,
                y: 59,
                hold: false
            })
        );
    }

    #[test]
    fn taps_report_the_position_inside_the_dial() {
        for (code, start_x, dial, x) in [
            (0x40, 0x5c, 0, 92),
            (0x41, 0xed, 1, 37),
            (0x42, 0x1f4, 2, 100),
            (0x43, 0x2c9, 3, 113),
        ] {
            let quick = [event(0, 1, start_x), event(code, 0, start_x)];
            assert_eq!(
                run(&quick),
                Some(Touch::Tap {
                    dial,
                    x,
                    y: 50,
                    hold: false
                })
            );
        }
    }

    #[test]
    fn long_touch_is_a_hold() {
        let mut reports = vec![event(0, 1, 0x2c9)];
        reports.extend(vec![sample(0x2c9, 0x5c); 15]);
        reports.push(event(0x43, 0, 0x2c9));
        assert_eq!(
            run(&reports),
            Some(Touch::Tap {
                dial: 3,
                x: 113,
                y: 77,
                hold: true
            })
        );
    }

    #[test]
    fn coordinate_releases_identify_taps_and_ignore_gaps() {
        for (x, dial) in [(111, 0), (302, 1), (500, 2), (700, 3)] {
            let Some(Touch::Tap { dial: tapped, .. }) = run(&[event(0, 1, x), event(0, 0, x)])
            else {
                panic!("touch at {x} did not produce a tap");
            };
            assert_eq!(tapped, dial);
        }
        for x in [0, 190, 390, 590, 790] {
            assert_eq!(run(&[event(0, 1, x), event(0, 0, x)]), None);
        }
        let mut malformed = event(0, 0, 111);
        malformed[13] = 1;
        assert_eq!(run(&[malformed]), None);
    }

    #[test]
    fn keys_and_knobs_are_left_to_the_input_decoder() {
        for code in [0x01, 0x0a, 0x37, 0xa0] {
            let report = event(code, 1, 0);
            assert_eq!(
                TouchTracker::default().process(&report, Instant::now()),
                None
            );
        }
    }
}
