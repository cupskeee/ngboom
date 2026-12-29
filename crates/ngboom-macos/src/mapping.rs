//! Pure buffer mapping. Channels are numbered across a whole buffer list, which makes
//! interleaved (one buffer, N channels) and non-interleaved (N buffers) data look the same.
//! Everything here is total: short, empty or missing buffers read as silence and drop writes.

/// One buffer of interleaved samples.
pub struct Buffer<S> {
    pub samples: S,
    pub channels: usize,
}

/// Where the stereo signal goes on the output device; zero-based channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Mono,
    Stereo(usize, usize),
}

impl Route {
    /// `preferred` holds the device's one-based stereo pair, if it reports one.
    pub fn new(channels: usize, preferred: Option<[u32; 2]>) -> Option<Self> {
        match channels {
            0 => None,
            1 => Some(Route::Mono),
            _ => {
                let pair = preferred
                    .map(|p| p.map(|c| c as usize))
                    .filter(|&[l, r]| l != r && [l, r].iter().all(|c| (1..=channels).contains(c)))
                    .unwrap_or([1, 2]);
                Some(Route::Stereo(pair[0] - 1, pair[1] - 1))
            }
        }
    }
}

/// The buffer holding `channel`, and the channel's index inside it.
fn locate<S>(
    buffers: impl Iterator<Item = Buffer<S>>,
    mut channel: usize,
) -> Option<(Buffer<S>, usize)> {
    for buffer in buffers {
        if channel < buffer.channels {
            return Some((buffer, channel));
        }
        channel -= buffer.channels;
    }
    None
}

/// Frames available for `channel`.
pub fn frames<S: AsRef<[f32]>>(buffers: impl Iterator<Item = Buffer<S>>, channel: usize) -> usize {
    locate(buffers, channel).map_or(0, |(b, _)| b.samples.as_ref().len() / b.channels)
}

/// Copy one channel, from frame `start`, into one side of an interleaved stereo block.
pub fn read_channel<'a>(
    buffers: impl Iterator<Item = Buffer<&'a [f32]>>,
    channel: usize,
    start: usize,
    stereo: &mut [f32],
    side: usize,
) {
    let mut frames = stereo.as_chunks_mut::<2>().0.iter_mut();
    if let Some((buffer, offset)) = locate(buffers, channel) {
        let source = buffer.samples.chunks_exact(buffer.channels).skip(start);
        // `source` first: zip then never consumes a stereo frame it cannot fill.
        for (from, to) in source.zip(&mut frames) {
            to[side] = from[offset];
        }
    }
    frames.for_each(|to| to[side] = 0.0);
}

/// Write `values` to one channel from frame `start`. Non-finite samples become silence.
pub fn write_channel<'a>(
    buffers: impl Iterator<Item = Buffer<&'a mut [f32]>>,
    channel: usize,
    start: usize,
    values: impl Iterator<Item = f32>,
) {
    if let Some((buffer, offset)) = locate(buffers, channel) {
        let target = buffer.samples.chunks_exact_mut(buffer.channels).skip(start);
        for (to, value) in target.zip(values) {
            to[offset] = if value.is_finite() { value } else { 0.0 };
        }
    }
}

/// Highest absolute finite sample.
pub fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .map(|s| s.abs())
        .filter(|s| s.is_finite())
        .fold(0.0, f32::max)
}

/// What identifies an input stream: its channel count and terminal type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamKind {
    pub channels: u32,
    pub terminal: u32,
}

/// Which aggregate input stream is the tap, given the output device's own input streams.
///
/// The headers do not document where tap streams go, and picking the wrong one would send a
/// microphone to the speakers. So accept only a position that leaves exactly the device's own
/// streams, and refuse when both ends fit.
pub fn tap_stream(
    aggregate: &[StreamKind],
    device: &[StreamKind],
    tap_channels: u32,
) -> Result<usize, &'static str> {
    let last = device.len();
    if aggregate.len() != last + 1 {
        return Err("the aggregate device does not have exactly one tap stream");
    }
    let fits = |tap: usize, rest: &[StreamKind], terminals: bool| {
        aggregate[tap].channels == tap_channels
            && rest
                .iter()
                .zip(device)
                .all(|(a, d)| a.channels == d.channels && (!terminals || a.terminal == d.terminal))
    };
    for terminals in [false, true] {
        let at_end = fits(last, &aggregate[..last], terminals);
        let at_start = fits(0, &aggregate[1..], terminals);
        match (at_end, at_start) {
            (true, false) => return Ok(last),
            (false, true) => return Ok(0),
            (true, true) if last == 0 => return Ok(0),
            (false, false) if !terminals => {
                return Err("no input stream matches the tap format");
            }
            _ => {}
        }
    }
    Err("cannot tell the tap from the output device's own inputs")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bufs<'a>(list: &'a [(&'a [f32], usize)]) -> impl Iterator<Item = Buffer<&'a [f32]>> {
        list.iter()
            .map(|&(samples, channels)| Buffer { samples, channels })
    }

    fn read(list: &[(&[f32], usize)], channels: [usize; 2], start: usize, n: usize) -> Vec<f32> {
        let mut out = vec![9.0; n * 2];
        for (side, ch) in channels.into_iter().enumerate() {
            read_channel(bufs(list), ch, start, &mut out, side);
        }
        out
    }

    #[test]
    fn interleaved_and_planar_read_the_same() {
        let expected = [1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        assert_eq!(read(&[(&expected, 2)], [0, 1], 0, 3), expected);
        let planar: [(&[f32], usize); 2] = [(&[1.0, 2.0, 3.0], 1), (&[-1.0, -2.0, -3.0], 1)];
        assert_eq!(read(&planar, [0, 1], 0, 3), expected);
    }

    #[test]
    fn read_skips_device_inputs_even_when_disabled() {
        // A disabled stream has no data but keeps its channel count.
        let list: [(&[f32], usize); 2] = [(&[], 1), (&[1.0, 2.0, 3.0, 4.0], 2)];
        assert_eq!(read(&list, [1, 2], 0, 2), [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(frames(bufs(&list), 1), 2);
        assert_eq!(frames(bufs(&list), 0), 0);
        assert_eq!(frames(bufs(&list), 7), 0);
    }

    #[test]
    fn short_or_missing_input_is_silence() {
        let list: [(&[f32], usize); 1] = [(&[1.0, 2.0, 3.0, 4.0], 2)];
        assert_eq!(read(&list, [0, 1], 1, 3), [3.0, 4.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(read(&list, [0, 1], 99, 1), [0.0, 0.0]);
        assert_eq!(read(&[], [0, 1], 0, 1), [0.0, 0.0]);
        assert_eq!(read(&[(&[1.0], 0)], [0, 1], 0, 1), [0.0, 0.0]);
    }

    #[test]
    fn mono_tap_feeds_both_sides() {
        assert_eq!(
            read(&[(&[1.0, 2.0], 1)], [0, 0], 0, 2),
            [1.0, 1.0, 2.0, 2.0]
        );
    }

    #[test]
    fn write_touches_only_its_channel() {
        let mut data = [0.0; 8];
        fn one(data: &mut [f32]) -> impl Iterator<Item = Buffer<&mut [f32]>> {
            std::iter::once(Buffer {
                samples: data,
                channels: 4,
            })
        }
        write_channel(one(&mut data), 2, 1, [5.0, 6.0, 7.0].into_iter());
        assert_eq!(data, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 0.0]);
        write_channel(one(&mut data), 9, 0, [1.0].into_iter());
        write_channel(one(&mut data), 0, 0, [f32::NAN, f32::INFINITY].into_iter());
        assert_eq!(data, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 0.0]);
    }

    #[test]
    fn routes() {
        assert_eq!(Route::new(0, None), None);
        assert_eq!(Route::new(1, Some([1, 2])), Some(Route::Mono));
        assert_eq!(Route::new(2, None), Some(Route::Stereo(0, 1)));
        assert_eq!(Route::new(8, Some([3, 4])), Some(Route::Stereo(2, 3)));
        for bad in [[0, 1], [1, 1], [1, 9]] {
            assert_eq!(Route::new(8, Some(bad)), Some(Route::Stereo(0, 1)));
        }
    }

    #[test]
    fn peak_ignores_non_finite() {
        assert_eq!(peak(&[0.5, -0.75, f32::NAN, f32::NEG_INFINITY]), 0.75);
        assert_eq!(peak(&[]), 0.0);
    }

    fn kind(channels: u32, terminal: u32) -> StreamKind {
        StreamKind { channels, terminal }
    }

    #[test]
    fn tap_stream_position() {
        let (tap, mono_mic, stereo_mic) = (kind(2, 0), kind(1, 7), kind(2, 7));
        assert_eq!(tap_stream(&[tap], &[], 2), Ok(0));
        assert_eq!(tap_stream(&[mono_mic, tap], &[mono_mic], 2), Ok(1));
        assert_eq!(tap_stream(&[tap, mono_mic], &[mono_mic], 2), Ok(0));
        // Same channel counts: the terminal type decides.
        assert_eq!(tap_stream(&[stereo_mic, tap], &[stereo_mic], 2), Ok(1));
        assert_eq!(tap_stream(&[tap, stereo_mic], &[stereo_mic], 2), Ok(0));
        // Indistinguishable, incomplete or wrong: refuse.
        assert!(tap_stream(&[tap, tap], &[tap], 2).is_err());
        assert!(tap_stream(&[mono_mic], &[mono_mic], 2).is_err());
        assert!(tap_stream(&[], &[], 2).is_err());
        assert!(tap_stream(&[kind(1, 0)], &[], 2).is_err());
    }
}
