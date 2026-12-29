//! Minimal streaming WAV access. The format chunk is copied verbatim, so the output keeps the
//! input's exact sample format and speaker layout.
use std::io::{self, Read, Seek, SeekFrom, Write};

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xFFFE;
/// The rest of a `KSDATAFORMAT_SUBTYPE_*` GUID, after the two bytes that hold the format tag.
const SUBTYPE_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71];

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    chunk: Vec<u8>,
    pub channels: u16,
    pub sample_rate: u32,
    float: bool,
    /// Bytes per sample as stored.
    container: usize,
    /// Meaningful bits, stored in the high end of the container.
    bits: u32,
}

impl Format {
    fn parse(chunk: Vec<u8>) -> Result<Self, String> {
        if chunk.len() < 16 {
            return Err("damaged format chunk".into());
        }
        let mut tag = u16_at(&chunk, 0);
        let channels = u16_at(&chunk, 2);
        let align = usize::from(u16_at(&chunk, 12));
        let mut bits = u32::from(u16_at(&chunk, 14));
        if tag == EXTENSIBLE {
            if chunk.len() < 40 || chunk[26..40] != SUBTYPE_TAIL {
                return Err("unsupported extensible format".into());
            }
            tag = u16_at(&chunk, 24);
            // 0 means that all bits are used.
            match u32::from(u16_at(&chunk, 18)) {
                0 => {}
                valid => bits = valid,
            }
        }
        if channels == 0 || align == 0 || align % usize::from(channels) != 0 {
            return Err("damaged format chunk".into());
        }
        let container = align / usize::from(channels);
        let supported = match tag {
            PCM => (2..=4).contains(&container) && (16..=container as u32 * 8).contains(&bits),
            FLOAT => container == 4 && bits == 32,
            _ => false,
        };
        if !supported {
            return Err(format!(
                "unsupported sample format (type {tag}, {bits} bits in {container} bytes)"
            ));
        }
        Ok(Self {
            channels,
            sample_rate: u32_at(&chunk, 4),
            float: tag == FLOAT,
            container,
            bits,
            chunk,
        })
    }

    fn decode(&self, b: &[u8]) -> f32 {
        if self.float {
            return f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        let mut word = [0; 4];
        word[4 - b.len()..].copy_from_slice(b);
        (f64::from(i32::from_le_bytes(word)) / 2f64.powi(31)) as f32
    }

    fn encode(&self, sample: f32, out: &mut Vec<u8>) {
        if self.float {
            out.extend(sample.to_le_bytes());
            return;
        }
        let scale = 2f64.powi(self.bits as i32 - 1);
        let value = (f64::from(sample) * scale)
            .round()
            .clamp(-scale, scale - 1.0) as i32;
        let word = (value << (32 - self.bits)).to_le_bytes();
        out.extend(&word[4 - self.container..]);
    }
}

pub struct Reader<R> {
    input: R,
    pub format: Format,
    /// Audio bytes not read yet.
    left: u32,
    bytes: Vec<u8>,
}

impl<R: Read + Seek> Reader<R> {
    pub fn new(mut input: R) -> Result<Self, String> {
        let text = |e: io::Error| match e.kind() {
            io::ErrorKind::UnexpectedEof => "not a complete WAV file".into(),
            _ => e.to_string(),
        };
        let mut head = [0; 12];
        input.read_exact(&mut head).map_err(text)?;
        if !head.starts_with(b"RIFF") || !head.ends_with(b"WAVE") {
            return Err("not a WAV file".into());
        }
        let mut format = None;
        loop {
            let mut head = [0; 8];
            input.read_exact(&mut head).map_err(text)?;
            let size = u32_at(&head, 4);
            let padding = size % 2;
            match (&head[..4], &format) {
                (b"fmt ", None) => {
                    if size > 1024 {
                        return Err("damaged format chunk".into());
                    }
                    let mut chunk = vec![0; size as usize];
                    input.read_exact(&mut chunk).map_err(text)?;
                    format = Some(Format::parse(chunk)?);
                    input.seek_relative(padding.into()).map_err(text)?;
                }
                (b"data", Some(_)) => {
                    let format = format.unwrap();
                    if !(size as usize)
                        .is_multiple_of(format.container * usize::from(format.channels))
                    {
                        return Err("the audio data ends in the middle of a frame".into());
                    }
                    return Ok(Self {
                        input,
                        format,
                        left: size,
                        bytes: Vec::new(),
                    });
                }
                (b"data", None) => return Err("audio data without a format".into()),
                _ => {
                    let skip = i64::from(size) + i64::from(padding);
                    input.seek(SeekFrom::Current(skip)).map_err(text)?;
                }
            }
        }
    }

    pub fn data_bytes_left(&self) -> u32 {
        self.left
    }

    /// Appends up to `max` samples; fewer only at the end.
    pub fn read(&mut self, max: usize, out: &mut Vec<f32>) -> Result<(), String> {
        let size = self.format.container;
        let count = max.min(self.left as usize / size);
        self.bytes.resize(count * size, 0);
        self.input
            .read_exact(&mut self.bytes)
            .map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof => "the file is cut off".into(),
                _ => e.to_string(),
            })?;
        self.left -= (count * size) as u32;
        out.extend(self.bytes.chunks_exact(size).map(|b| self.format.decode(b)));
        Ok(())
    }
}

pub struct Writer<W> {
    output: W,
    format: Format,
    left: u32,
    padding: bool,
    bytes: Vec<u8>,
}

impl<W: Write> Writer<W> {
    /// Exactly `data_bytes` of audio must follow.
    pub fn new(mut output: W, format: Format, data_bytes: u32) -> io::Result<Self> {
        let mut head = Vec::new();
        head.extend(b"WAVEfmt ");
        head.extend((format.chunk.len() as u32).to_le_bytes());
        head.extend(&format.chunk);
        head.resize(head.len().next_multiple_of(2), 0);
        if format.float {
            let frame = format.container as u32 * u32::from(format.channels);
            head.extend(b"fact\x04\0\0\0");
            head.extend((data_bytes / frame).to_le_bytes());
        }
        head.extend(b"data");
        head.extend(data_bytes.to_le_bytes());
        let padding = data_bytes % 2 == 1;
        let riff = (head.len() as u32 + u32::from(padding))
            .checked_add(data_bytes)
            .ok_or_else(|| io::Error::other("too long for a WAV file"))?;
        output.write_all(b"RIFF")?;
        output.write_all(&riff.to_le_bytes())?;
        output.write_all(&head)?;
        Ok(Self {
            output,
            format,
            left: data_bytes,
            padding,
            bytes: Vec::new(),
        })
    }

    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.bytes.clear();
        for &sample in samples {
            self.format.encode(sample, &mut self.bytes);
        }
        self.left = u32::try_from(self.bytes.len())
            .ok()
            .and_then(|n| self.left.checked_sub(n))
            .ok_or_else(|| io::Error::other("more audio than announced"))?;
        self.output.write_all(&self.bytes)
    }

    pub fn finish(mut self) -> io::Result<()> {
        if self.left != 0 {
            return Err(io::Error::other("less audio than announced"));
        }
        if self.padding {
            self.output.write_all(&[0])?;
        }
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn pcm(channels: u16, container: u16, bits: u16) -> Vec<u8> {
        let align = channels * container;
        let mut c = Vec::new();
        c.extend(PCM.to_le_bytes());
        c.extend(channels.to_le_bytes());
        c.extend(48_000u32.to_le_bytes());
        c.extend((48_000 * u32::from(align)).to_le_bytes());
        c.extend(align.to_le_bytes());
        c.extend(bits.to_le_bytes());
        c
    }

    fn extensible(channels: u16, container: u16, valid: u16, mask: u32) -> Vec<u8> {
        let mut c = pcm(channels, container, container * 8);
        c[..2].copy_from_slice(&EXTENSIBLE.to_le_bytes());
        c.extend(22u16.to_le_bytes());
        c.extend(valid.to_le_bytes());
        c.extend(mask.to_le_bytes());
        c.extend(PCM.to_le_bytes());
        c.extend(SUBTYPE_TAIL);
        c
    }

    fn round_trip(chunk: Vec<u8>, data: &[u8]) -> (Vec<f32>, Vec<u8>) {
        let format = Format::parse(chunk).unwrap();
        let mut file = Vec::new();
        let mut w = Writer::new(&mut file, format.clone(), data.len() as u32).unwrap();
        let samples: Vec<f32> = data
            .chunks_exact(format.container)
            .map(|b| format.decode(b))
            .collect();
        w.write(&samples).unwrap();
        w.finish().unwrap();
        assert_eq!(file.len() % 2, 0);
        assert_eq!(u32_at(&file, 4) as usize, file.len() - 8);
        let mut r = Reader::new(Cursor::new(&file)).unwrap();
        assert_eq!(r.format, format);
        let mut again = Vec::new();
        r.read(usize::MAX, &mut again).unwrap();
        assert_eq!(again, samples);
        (samples, file)
    }

    #[test]
    fn valid_bits_are_the_high_ones() {
        // Half scale, then minus one step of 24 bits, in 32-bit containers.
        let data = [0, 0, 0, 0x40, 0, 0xFF, 0xFF, 0xFF];
        for chunk in [extensible(1, 4, 24, 4), pcm(1, 4, 24)] {
            let (samples, file) = round_trip(chunk, &data);
            assert_eq!(samples, [0.5, -(2f32.powi(-23))]);
            assert!(file.ends_with(&data));
        }
    }

    #[test]
    fn odd_data_is_padded() {
        let (samples, _) = round_trip(pcm(1, 3, 24), &[0, 0, 0xC0]);
        assert_eq!(samples, [-0.5]);
    }

    #[test]
    fn full_scale_does_not_wrap() {
        for (container, bits) in [(2, 16), (3, 24), (4, 24), (4, 32), (3, 20)] {
            let format = Format::parse(pcm(1, container, bits)).unwrap();
            let mut out = Vec::new();
            for (sample, low) in [(2.0, 0.999), (-2.0, -1.0)] {
                out.clear();
                format.encode(sample, &mut out);
                let back = format.decode(&out);
                assert!((back - low).abs() < 2e-3, "{bits}: {sample} -> {back}");
            }
        }
    }

    #[test]
    fn unsupported_and_damaged_files_are_refused() {
        for chunk in [
            pcm(1, 1, 8),
            pcm(0, 2, 16),
            pcm(1, 2, 24),
            extensible(1, 4, 33, 0),
            vec![1; 10],
        ] {
            assert!(Format::parse(chunk).is_err());
        }
        let (_, file) = round_trip(pcm(2, 2, 16), &[1; 64]);
        for len in 0..file.len() {
            let mut samples = Vec::new();
            let read = Reader::new(Cursor::new(&file[..len]))
                .and_then(|mut r| r.read(usize::MAX, &mut samples));
            assert!(read.is_err(), "cut to {len} bytes");
        }
    }
}
