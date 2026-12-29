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
| [Background](#backgrounds) | An image, animated GIF or MP4 video behind the keys and touch strip, optionally a different one per profile |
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

# Image, GIF or MP4 video behind the keys and touch strip.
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
# "My games" = "~/Videos/games.mp4"
```

An optional `leds.toml` in the same folder overrides the `[leds]` section. It uses
the same settings without the `leds` prefix.

### Backgrounds

Show an image, an animated GIF or a video behind the keys and touch strip. For example,
a video for most profiles and a GIF for one of them:

```toml
background = "~/Videos/deck.mp4"
background_see_through = true

[profile_backgrounds]
"My games" = "~/Pictures/games.gif"
```

Replug the deck after changing the file.

| Type | Files |
| --- | --- |
| Image | PNG, JPEG, BMP |
| Animation | GIF |
| Video | MP4 with the H.264 codec, played without sound |

The background is scaled and cropped to fill the 800x480 screen, so a file of that size
or shape fits exactly. The path can be absolute, start with `~/`, or be relative to the
folder with `config.toml`. On Windows, put the path in single quotes:
`'C:\Pictures\deck.png'`.

If a file is missing or can't be read, the plugin logs a warning and leaves it out: a
profile falls back to `background`, and without that the background is black.

Backgrounds need the continuous strip, so they don't work with `bgpic = false`. On
Windows, where the firmware version can't be detected, set `bgpic = true`.

#### See-through icons

The background shows on empty keys, around the key images and behind the touch strip.
OpenDeck sends key and knob images without transparency, so by default they cover it
with black. With `background_see_through = true`, black and nearly black pixels let
the background through. This also applies to dark parts of the icons themselves.

#### A background for each profile

List profiles under `[profile_backgrounds]` with their names from OpenDeck. Put names
with spaces or other special characters in quotes. Other profiles use `background`, or
stay black without it. Like any TOML section, this one goes below the settings that
aren't in a section. If you rename a profile, change its name here too.

OpenDeck doesn't tell plugins which profile is active, so the plugin reads it from
OpenDeck's own files. If a future version of OpenDeck changes those, every profile
uses `background`.

#### GIFs and videos

GIFs and videos play in a loop. Short ones work best: they are kept in memory, and very
long ones are cut off with a warning in the log. A large video can stutter the first
time it plays, because it is still loading.

`background_fps` limits the frame rate, from 1 to 30. Animations above it skip frames
evenly, but play at their normal speed:

| Frame rate of the file | With `background_fps = 25` (default) | With `background_fps = 30` |
| --- | --- | --- |
| 24 or 25 | All frames | All frames |
| 30 | 15 fps | All frames |
| 60 | 20 fps | 30 fps |

A higher limit compresses detailed frames more. Lower it if keys and knobs respond
slowly.

HEVC (H.265) videos, which iPhones often record, aren't supported. Convert them to H.264
first. macOS can do that by itself:

```sh
avconvert --preset Preset1280x720 --source input.mov --output deck.mp4
```

On other systems, use [FFmpeg](https://ffmpeg.org):

```sh
ffmpeg -i input.mov -an -vf scale=-2:720 -c:v libx264 -pix_fmt yuv420p deck.mp4
```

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
