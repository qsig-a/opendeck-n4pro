![Plugin Icon](assets/icon.png)

# OpenDeck plugin for the VSD Inside N4 Pro

Unofficial [OpenDeck](https://github.com/nekename/OpenDeck) support for the
[VSD Inside Stream Dock N4 Pro](https://www.vsdinside.com/products/vsdinside-stream-dock-n4-pro)
(USB `5548:1023`).

This is a fork of [ambiso/opendeck-akp05](https://github.com/ambiso/opendeck-akp05),
which supports many more decks. Use that plugin if you have a different one.

## What works

| Control | Support |
| --- | --- |
| 10 LCD keys | Images, press and release |
| 4 knobs | Turn and press. The deck doesn't report when a knob is released, so holding one isn't possible |
| Knob LEDs | Color and brightness |
| Background | An image, animated GIF or MP4 video behind the keys and touch strip, optionally a different one per profile |
| Touch strip | One continuous image, taps with position, and swipes as an extra knob |
| Vibration | On or off |
| Sleep, wake and replugging | Yes |

Developed on macOS with firmware `V4.VSD N4 Pro.02.010`. Linux and Windows
builds haven't been tested on a deck.

## Installation

Requires OpenDeck 2.5.0 or newer. The LED brightness gauge needs 2.14 or newer.

1. **Remove the opendeck-akp05 plugin if you have it.** Both plugins would control the deck at the same time.
2. Download `opendeck-n4pro-<version>.plugin.zip` from the [latest release](https://github.com/qsig-a/opendeck-n4pro/releases/latest) (the same file works on Linux, macOS and Windows), or [build it yourself](#building).
3. In OpenDeck, choose **Plugins → Install from file** and select the ZIP.
4. On Linux, copy the [udev rules](./40-opendeck-n4pro.rules) to `/etc/udev/rules.d/`, run `sudo udevadm control --reload-rules`, and replug the deck.

OpenDeck shows a fifth knob for this deck. That one is for [swiping the touch strip](#touch-strip-and-the-fifth-knob).

OpenDeck treats the deck as a new device, so profiles made with opendeck-akp05
don't carry over.

## Touch strip and the fifth knob

**OpenDeck shows five knobs, but the deck has four. The fifth one is for swiping the
touch strip.**

![Swiping the touch strip on the deck is the fifth knob in OpenDeck](docs/layout.svg)

| On the deck | In OpenDeck |
| --- | --- |
| Swipe left | Knob 5 turns anticlockwise |
| Swipe right | Knob 5 turns clockwise |
| Tap the strip above a knob | Touch event for that knob's action |

You can put any knob action on knob 5. It can only be turned, not pressed, and its
icon doesn't appear on the deck.

### Switch profiles by swiping

1. In OpenDeck, create the profiles you want to swipe between.
2. Drag **Switch Profile** onto knob 5.
3. Enter a profile name under **Dial rotate anticlockwise** (swipe left) and **Dial rotate clockwise** (swipe right). Names must match exactly; for a profile in a folder, use `Folder/Name`.
4. Repeat this in each of those profiles. Otherwise you can swipe into a profile but not back out.

For example, with three profiles:

| Profile | Dial rotate anticlockwise | Dial rotate clockwise |
| --- | --- | --- |
| Default | Work | Games |
| Work | Games | Default |
| Games | Default | Work |

The plugin can't switch profiles by itself, because OpenDeck only accepts that from
its own actions.

### Taps

Taps are sent to the action on the knob below as a touch event. Many actions,
including the ones that come with OpenDeck, only respond to the knob itself. To
make a tap press the knob instead, set `strip_taps = "press"` in the
[configuration](#configuration).

## Configuration

Create `config.toml` in the folder for your system, then replug the deck to apply it.

- macOS: `~/Library/Application Support/opendeck-n4pro/`
- Linux: `~/.config/opendeck-n4pro/`
- Windows: `%APPDATA%\opendeck-n4pro\`

Every setting is optional:

```toml
# "touch" (default) or "press"
strip_taps = "touch"

# Omit to leave the deck's current setting alone.
vibration = false

# Crop dark padding around knob images on the strip.
auto_crop = false

# Image behind the keys and touch strip.
# background = "background.png"

# Let the background show through black areas of key and knob images.
background_see_through = false

# Most frames per second for animated backgrounds, 1-30.
background_fps = 25

# Force the continuous strip on or off. Normally chosen by firmware version.
# bgpic = true

[leds]
brightness = 100 # 0-100

[leds.mode.Static]
# One RGB color per knob. Missing entries repeat the last one.
colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]]

# Backgrounds for specific OpenDeck profiles.
# [profile_backgrounds]
# Default = "background.png"
# "My games" = "~/Pictures/games.png"
```

An optional `leds.toml` in the same folder overrides the `[leds]` section. It uses
the same settings without the `leds` prefix.

### Background image

Set `background` to a PNG, JPEG, BMP, GIF or MP4 file. It is scaled and cropped to fill the
800x480 screen, so an image of that size or shape fits exactly. The path can be
absolute, start with `~/`, or be relative to the folder with `config.toml`. On
Windows, put the path in single quotes: `'C:\Pictures\deck.png'`.

The background shows on empty keys, around the key images and behind the touch strip.
OpenDeck sends key and knob images without transparency, so by default they cover it
with black. With `background_see_through = true`, black and nearly black pixels let
the background through. This also applies to dark parts of the icons themselves.

If an image is missing or can't be read, the plugin logs a warning and leaves it out:
a profile falls back to `background`, and without that the background is black. The background needs the continuous strip, so it doesn't work with
`bgpic = false`. On Windows, where the firmware version can't be detected, set
`bgpic = true`.

To use a different image in some profiles, list them under `[profile_backgrounds]` with
the profile names from OpenDeck. Put names with spaces or other special characters in
quotes. Other profiles use `background`, or stay black without it. Like any TOML
section, this one goes below the settings that aren't in a section. If you rename a
profile, change its name here too.

OpenDeck doesn't tell plugins which profile is active, so the plugin reads it from
OpenDeck's own files. If a future version of OpenDeck changes those, every profile
uses `background`.

### Animated backgrounds

GIFs and MP4 videos play in a loop, also as profile backgrounds. Videos play without
sound and must use the H.264 codec. HEVC, which iPhones often record, isn't supported.

Short loops work best. An animation starts while the rest is still loading, so a large
video can stutter the first time it plays. Very long ones are cut off, with a warning in
the log.

Animations with more than `background_fps` frames per second skip frames evenly, but play
at their normal speed. For example, a 30 fps video plays at 15 fps by default, and at
30 fps with `background_fps = 30`. A higher limit compresses detailed frames more. Lower
it if keys and knobs respond slowly.

### Knob LED actions

- **Knob LED Color** sets the color of all knob LEDs when you press the key.
- **Knob LED Brightness** dims the LEDs as you turn the knob. Press the knob or tap the strip above it to turn them off and on.

Changes, including turning the LEDs off, are saved to `led_state.toml` next to
`config.toml` and take priority over it. Delete that file and restart OpenDeck to
return to your configuration.

## Building

### macOS

With [Rust](https://rustup.rs) 1.92 or newer:

```sh
scripts/build-mac.sh
scripts/package-local.sh
```

Then install `build/opendeck-n4pro-local.plugin.zip`.

### Linux and Windows

On Linux, with Nix and flakes enabled:

```sh
nix develop
just build-linux
just build-win
```

`nix flake check --print-build-logs` runs the tests, lints and audits. CI builds
all platforms and combines them into one ZIP; pushing a tag publishes it as a release.

## Credits

Almost all of the device support comes from
[opendeck-akp05](https://github.com/ambiso/opendeck-akp05) by ambiso and its
contributors, whose commits are kept in this repository's history. It builds on
[opendeck-akp03](https://github.com/4ndv/opendeck-akp03) and
[mirajazz](https://github.com/4ndv/mirajazz) by Andrey Viktorov, and on
[elgato-streamdeck](https://github.com/streamduck-org/elgato-streamdeck).

Licensed under the [GPL-3.0](LICENSE).
