# macOS adapter

`crates/ngboom-macos` processes everything the Mac plays, using Core Audio process taps
(macOS 14.2 or later). It needs no driver and no change to the default output device.

**Status:** two live tests so far (2026-12-29, macOS 27.2.1, built-in speakers at 48 kHz, about 60 seconds each).
Neutral settings: the prompt named Ngboom and sound was processed at an unchanged level. Bass preset with +3 dB boost:
quiet parts rose by 3.2 to 3.6 dB and loud parts were held at the -1 dB ceiling. Both stopped by themselves.
Items marked *(to verify)* are still assumptions.

## Signal path

```
all other processes --> tap (stereo mix, muted at the source while read)
                          |
                          v
        private aggregate device = default output device (clock) + tap (drift compensated)
                          |
                          v  IOProc: tap stream -> Engine -> output streams
                       speakers
```

- **Listening first.** A session starts with an unmuted tap and plays silence itself, so apps stay audible
  directly. Once the tap has delivered a non-zero sample, the next `poll` rebuilds the pipeline with a muting tap
  and processing starts. Expect the first moment of sound to be unprocessed and a short gap or overlap at the switch
  *(to verify)*. Later rebuilds in the same session mute at once.
- **Back to listening on suspicious silence.** If the tap delivers only zeros for 5 seconds while another process has
  audio output running, `poll` returns to the unmuted tap, in case the permission was withdrawn *(to verify)*. An app
  that really plays long digital silence causes the same, so its next sound starts unprocessed for a moment.
- **One session per user.** Two would capture and mute each other. `Session::start` takes a lock on
  `io.github.ngboom.lock` in the user's cache directory (`getconf DARWIN_USER_CACHE_DIR`) and fails if it is held. The
  kernel releases it when the process dies. Copies started by different users, including root, are not detected.
- Our own process is excluded from the tap. If Core Audio does not list our PID, start fails, because
  going on would feed our output back into the input.
- When processing, the tap uses `CATapMutedWhenTapped`: apps are silenced only while the tap is being read. The tap and
  the aggregate device are private, so normal audio should return if the process dies *(to verify)*.
- The tap is global. Audio that apps send to a device other than the default one is also captured and
  comes out of the default device.
- The default output device is the aggregate's clock, and the tap is resampled to follow it.

### Callback

`render.rs` runs on the audio thread. It works in blocks of 512 frames from a preallocated buffer, so
any frame count is accepted. `mapping.rs` numbers channels across the whole buffer list, so interleaved
and non-interleaved data take the same path.

- Mono output gets the average of left and right. Other devices get the signal on their preferred
  stereo pair; remaining channels stay silent.
- Non-finite output samples are replaced by silence.
- If the engine panics, that cycle is redone unprocessed, `faults` is incremented, and the engine is not
  called again until the pipeline is rebuilt. Rust's panic hook still runs once on the audio thread and
  prints a message, so one glitch is possible at that moment.

### Which input is the tap

If the output device also has inputs, such as a USB headset, its microphone streams are part of the
aggregate device too. The headers do not say in which order. `mapping::tap_stream` compares the aggregate's streams with the
device's own, first by channel count, then by terminal type. If the tap could be at either end, start is
refused: guessing wrong would play the microphone through the speakers. The device's own inputs are
switched off for our callback (`kAudioDevicePropertyIOProcStreamUsage`), so the microphone should not be
opened *(to verify)*.

### Following changes

`Session::poll` compares the current default device with the one the pipeline was built for on every call, and once per
second also the sample rate, stream formats and tap format. It rebuilds on any difference. If that fails it returns an error, audio
plays unprocessed, and later calls retry at most once per second. The CLI prints the error and keeps polling.

`poll` also watches the callback count. If it stands still for 2 seconds, or for 5 seconds right after a start, the
pipeline is torn down so that apps are audible again, `poll` returns an error, and the next retry rebuilds it.

By default the HAL delivers notifications on the main run loop, which a command-line program does not
run. `Session::start` therefore asks the HAL to use its own thread for this process.

### Refused configurations

- macOS below 14.2. The tap functions are looked up at run time, so the program still loads there and
  can say so.
- The tap, the aggregate device and the output device do not all report the same sample rate. Drift
  compensation may well handle this, but it is refused until tested *(to verify with a 44.1 kHz or
  96 kHz device)*.
- Streams that are not 32-bit float.
- Output devices that cannot be part of an aggregate device, which may include Multi-Output Devices
  *(to verify)*.

### Teardown

Stop IO, unregister the callback, destroy the aggregate device, destroy the tap. Each step belongs to an owner
type, and the same order applies when start fails halfway and when a `Session` is dropped.

The headers do not say that unregistering waits for a running callback. The callback therefore raises a flag while it
runs, and its context is freed only after the flag is down. If that takes longer than 100 ms, the context is leaked.

### Bindings

The FFI is written by hand, about 25 functions, checked against the SDK headers. `objc2-core-audio` would
add several crates and link the tap functions strongly, which would stop the program from loading before
macOS 14.2 instead of giving a clear error.

## Permission

Reading a tap needs the "System Audio Recording" permission.

- The app must have `NSAudioCaptureUsageDescription` in its Info.plist. macOS asks the first time recording
  starts from an aggregate device that contains a tap [1]. Creating the tap does not ask; starting IO does [2].
- **A missing or denied permission is not an error.** Every call succeeds and the tap delivers zeros [2].
  Core Audio offers no documented way to ask for the state. The sign is `input_peak` staying at exactly 0 in `stats()` while
  something is playing, with `callbacks` increasing. Because a session listens first, apps then stay audible and
  unprocessed. If the permission is withdrawn while a session is already processing, the Mac should be silent for about 5
  seconds at most, see "Signal path" *(to verify)*.
- **Launching from a terminal blames the terminal.** macOS attributes the request to the *responsible process*,
  which for a program started from a shell is the terminal app. Launching a bundle from Finder or with `open` makes
  the app itself responsible; this does not work for a bare executable [3]. Developers report that the same tool
  prompts from Apple's Terminal, but gets no prompt and silence from some other terminals and from apps that spawn it [4].

So run the bundle through `open`, not `target/release/ngboom` and not `Ngboom.app/Contents/MacOS/ngboom`.

`bundle.sh` signs ad hoc. Such a signature has no stable identity, so expect to grant the permission again after a
rebuild *(to verify)*. A release needs a Developer ID signature and notarization.

## Build the bundle

```
crates/ngboom-macos/packaging/bundle.sh
```

This writes `dist/Ngboom.app`. It does not start it.

## Manual live test

A person must be at the Mac. Save your work and leave any call first.

**Before starting**

1. Take headphones off. Set the system volume to about 10%.
2. Open a second terminal with the emergency stop typed in: `killall -9 ngboom`. Normal audio should return at once.
   If it does not, run `sudo killall coreaudiod`, which restarts the audio service.
3. Note the default output device and its sample rate in Audio MIDI Setup.
4. Start with neutral settings: no boost, flat EQ, limiter on.
5. Before every start, check that `pgrep -x ngboom` prints nothing.

**First run**

6. Play quiet, familiar music.
7. Start the bundle. `--seconds` makes it stop by itself:

   ```
   open -n --stdout /tmp/ngboom.log --stderr /tmp/ngboom.log dist/Ngboom.app --args run --seconds 60
   ```

   The log gets a status line every 5 seconds (`in` is `input_peak`) and any warnings, including one for `faults`.
   Starting blocks while the permission prompt is open, and `--seconds` counts only after that. `out` runs 2 ms behind
   `in`, so a single line can show a peak in one and not the other. To change settings while it
   runs, add `--config` with an absolute path. To stop normally: `pkill -INT -x ngboom`.

8. Expect a prompt that names **Ngboom**. If it names the terminal, stop: it was not started through `open`. The music
   should stay audible while the prompt is open. Allow it.
9. If the log keeps saying "waiting for sound" after allowing, stop and start once more; an already running tap may
   keep delivering zeros.
10. To see who is responsible: `sudo launchctl procinfo $(pgrep -x ngboom) | grep responsible`.

**Check, one at a time**

| Step | Expect |
| --- | --- |
| Neutral settings | Music plays once, no echo or doubling; `input_peak` above 0; `faults` 0 |
| Small EQ change, then +3 dB boost | Audible, no clicks |
| Start with nothing playing, then play | First moment unprocessed, then processed; no long gap or doubling |
| Start a second copy | It exits with "already running"; the first is unaffected |
| Stop normally | Unprocessed music returns within a second |
| Start, then emergency stop | Unprocessed music returns |
| After each stop | No "Ngboom" device in Audio MIDI Setup |
| Switch output device while playing | Processing follows within one `poll` interval plus about 2 s |
| Change the sample rate in Audio MIDI Setup | Same; note any "sample rate mismatch" |
| Unplug the active device | Moves to the new default device, no crash |
| Output device with its own microphone | Starts or refuses clearly; no microphone indicator; speaking is never heard |
| Bluetooth headphones, mono and multichannel devices | Correct channels |
| Switch devices ten times in a row | No crash |
| Sleep and wake; 30 minutes of playback | No lasting silence, drift, dropouts or growing delay |

**Permission denied**

11. `tccutil reset AudioCapture io.github.ngboom`, start again with `--seconds 60` and choose *Don't Allow*. Apps should
    stay audible, and the log should keep saying "waiting for sound" and point to the permission. Then stop.

**Clean up**

12. Stop Ngboom, check that audio is normal, and run the `tccutil` command again if the permission is no longer wanted.

## Sources

Behaviour taken from the SDK headers (`AudioHardware.h`, `AudioHardwareBase.h`, `AudioHardwareDeprecated.h`,
`AudioHardwareTapping.h`, `CATapDescription.h`) and:

1. Apple, [Capturing system audio with Core Audio taps](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps)
2. Developer report, [2000 buffers of nothing](https://dev.to/nickdelv/2000-buffers-of-nothing-3i8)
3. Qt, [The curious case of the responsible process](https://www.qt.io/blog/the-curious-case-of-the-responsible-process)
4. Apple Developer Forums, [Command Line Tool doesn't trigger permission prompt for audio recording](https://developer.apple.com/forums/thread/771601)
5. Apple, [Resetting access to protected resources in macOS](https://developer.apple.com/documentation/xcode/resetting-access-to-protected-resources-in-macos)
