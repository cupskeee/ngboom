# Contributing

Bug reports, device reports and pull requests are welcome. For a larger change,
please open an issue first so we can agree on the approach.

## Checks

CI runs these on every pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

These need Rust 1.95 or later because of the menu bar app; the other crates stay
usable with 1.88. The tests need a C compiler on macOS and Linux. They never start live
processing, so they do not touch your system audio.

## Rules for the code

- **The audio thread never waits.** No allocation, locks or I/O in anything
  called from an audio callback.
- **`ngboom-core` stays portable.** It is `no_std`, has no unsafe code and knows
  nothing about operating systems. Platform code goes in its own crate.
- **Sound changes come with a test** that measures the result, such as a
  frequency response or a peak level.
- **Original work only.** Do not submit code, presets or data taken from
  commercial audio software, or found by reverse engineering it. Published
  papers, public formulas and openly licensed data are fine; name the source.

## Working on the menu bar app

`--demo` runs the whole app with made-up sound. It never touches your audio, asks
for no permission and saves nothing:

```sh
cargo run -p ngboom-app -- --demo
```

Its Settings page then has buttons that switch the pretend output and sound. To get a
picture of one state of the panel, build with `--features shots` and run
`ngboom-app panel --show blocked --theme dark --shot blocked.png`. The states are listed
in `window.rs`.

## Testing live audio on macOS

A mistake here can be loud or can silence the Mac. Follow the manual live test in
[docs/macos.md](docs/macos.md#manual-live-test): take headphones off, turn the
volume down and have the emergency stop ready.

## README images

`docs/images/generate.py` draws them from the engine's measured output. Run it
again after changing the equalizer or the presets:

```sh
cargo build --release
uv run docs/images/generate.py
```

## Licence

Unless you state otherwise, any contribution you intentionally submit for
inclusion in Ngboom, as defined in the Apache-2.0 licence, is licensed under both
MIT and Apache-2.0, without any additional terms or conditions.
