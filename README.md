<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.svg">
    <img src="docs/images/banner-light.svg" alt="Ngboom, open-source system-wide audio enhancer" width="860">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/cupskeee/ngboom/actions/workflows/ci.yml"><img src="https://github.com/cupskeee/ngboom/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-c2410c" alt="Rust 1.88 or later">
  <a href="#licence"><img src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-59636e" alt="Licence: MIT or Apache-2.0"></a>
</p>

Ngboom makes everything your computer plays sound fuller and louder, without
clipping. It is a small Rust engine with an equalizer, a volume boost and a
limiter. On macOS it processes all system audio without installing a driver.
Linux and Windows are next.

> [!NOTE]
> Ngboom is at an early stage. The menu bar app is new and there is no ready-made
> download yet. Settings and interfaces may still change.

## Features

- **Graphic equalizer** with 10 or 31 bands and 14 presets.
- **Up to 24 dB of boost**, with a 2 ms lookahead limiter that keeps every
  sample under the ceiling.
- **No driver on macOS.** It uses Core Audio process taps, and your default
  output device stays the same.
- **Light.** In a first live test it used about 0.8% of one core and 17 MB of
  memory.
- **In the menu bar on macOS.** Boost, presets and the equalizer are one click away.
- **Live settings.** From the command line, edit a text file while it runs and hear
  the change.
- **Usable elsewhere.** Process WAV files offline, or use the engine from Rust
  or C.

## Platforms

| | System audio | WAV files and C library |
| --- | --- | --- |
| **macOS** | Experimental, 14.2 or later | Works |
| **Linux** | Planned: LV2 or LADSPA plugin under PipeWire | Works; tested in CI only |
| **Windows** | Planned: Audio Processing Object (APO) | Works; tested in CI only |

## Get started

You need [Rust](https://rustup.rs) 1.88 or later, or 1.95 for the menu bar app.

```sh
git clone https://github.com/cupskeee/ngboom.git
cd ngboom
cargo build --release
```

### Enhance a WAV file

This works without touching your system audio, so it is the easiest first try:

```sh
./target/release/ngboom render in.wav out.wav --preset bass --boost 6
```

The output keeps the exact format, length and timing of the input. Tags and
other extra WAV chunks are not copied.

### Enhance everything your Mac plays

**Turn the volume down first**, to about 10%. Then build the app and open it:

```sh
crates/ngboom-macos/packaging/bundle.sh
open dist/Ngboom.app
```

An arch appears in the menu bar. It has a dot when Ngboom is on. Click it for the
controls; right-click it to turn Ngboom off or quit.

macOS asks for permission to record system audio, because that is how Ngboom
receives the sound. The audio is processed in memory, and never saved or sent
anywhere.

To run the command instead, for 20 seconds:

```sh
crates/ngboom-macos/packaging/bundle.sh cli
open -n --stdout /tmp/ngboom.log --stderr /tmp/ngboom.log \
    "dist/Ngboom CLI.app" --args run --seconds 20 --preset bass --boost 3
```

Leave out `--seconds` to keep it running, and stop it with
`pkill -INT -x ngboom`. Always start either one through `open`; otherwise macOS
gives the permission to your terminal instead. [docs/macos.md](docs/macos.md)
covers the design, an emergency stop and a careful first-run procedure.

## Settings

`ngboom presets` lists the presets, and `ngboom --help` lists every option.

| Option | Range | Default |
| --- | --- | --- |
| `--preset ID` | see `ngboom presets` | none |
| `--eq G1,G2,...` | 10 or 31 gains, -20 to 20 dB | flat |
| `--boost DB` | 0 to 24 | 0 |
| `--preamp DB` | -24 to 24 | 0 |
| `--ceiling DB` | -12 to 0 | -1 |

To change settings while Ngboom runs, pass `--config` with the absolute path of
a file like this. It overrides the command line and is applied about half a
second after each save.

```ini
boost = 6
ceiling = -1
eq = 4,3,2,0,0,0,0,1,2,3
limiter = on
```

## How it works

```text
sound in → preamp → equalizer → boost → limiter → sound out
```

Neighbouring bands of a graphic equalizer overlap, so filters set directly to
the slider values add up to something else. Ngboom solves for the filter gains
whose combined response meets the sliders. In the chart, the dots are the preset's
sliders and the line is the measured output:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/response-dark.svg">
    <img src="docs/images/response-light.svg" alt="Measured frequency response of the Bass Lift, Vocal, Electronic and Late Night presets. Each curve passes through its slider settings." width="860">
  </picture>
</p>

**Known limits**

- The equalizer meets its sliders within 0.2 dB for curves up to about ±12 dB.
  Extreme ones, such as neighbouring bands at +20 and -20 dB, can miss by up to
  8.3 dB.
- The limiter works on samples. Peaks between samples can go slightly higher
  after conversion to analogue, so keep the ceiling at -1 dB or lower.

### Crates

| Crate | Purpose |
| --- | --- |
| [`ngboom-core`](crates/ngboom-core) | The engine. `no_std`, no unsafe code, no allocation or locks; depends only on `libm` |
| [`ngboom-macos`](crates/ngboom-macos) | Runs system audio through the engine on macOS |
| [`ngboom-app`](crates/ngboom-app) | The menu bar app, drawn with egui |
| [`ngboom-ffi`](crates/ngboom-ffi) | C interface, documented in [`ngboom.h`](crates/ngboom-ffi/include/ngboom.h) |
| [`ngboom-cli`](crates/ngboom-cli) | The `ngboom` command |

## Roadmap

- [x] Engine, command line and C interface
- [x] First live processing on macOS
- [ ] Tests with Bluetooth headphones, device changes and sleep on macOS
- [x] macOS menu bar app, first version, not yet tested with live sound
- [ ] Launch at login and a shortcut for on and off
- [ ] Headphone correction and a night mode
- [ ] Linux system audio
- [ ] Windows system audio
- [ ] 3D surround for headphones

## Contributing

Reports of how Ngboom behaves with your audio devices are especially useful
right now. See [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

## Licence

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.
