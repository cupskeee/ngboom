//! Runs the binary. Never runs a valid `ngboom run`: that would touch live system audio.
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn ngboom(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ngboom"))
        .args(args)
        .output()
        .unwrap()
}

fn dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn tone(i: usize, channel: usize) -> f64 {
    0.1 * (i as f64 * 0.05 * (channel + 1) as f64).sin()
}

fn write_tone(path: &Path, bits: u16, format: SampleFormat, frames: usize) {
    let spec = WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: bits,
        sample_format: format,
    };
    let mut w = WavWriter::create(path, spec).unwrap();
    for i in 0..frames {
        for channel in 0..2 {
            let v = tone(i, channel);
            match format {
                SampleFormat::Float => w.write_sample(v as f32).unwrap(),
                SampleFormat::Int => w
                    .write_sample((v * (1i64 << (bits - 1)) as f64) as i32)
                    .unwrap(),
            }
        }
    }
    w.finalize().unwrap();
}

fn read(path: &Path) -> Vec<f64> {
    let r = WavReader::open(path).unwrap();
    let scale = (1i64 << (r.spec().bits_per_sample - 1)) as f64;
    match r.spec().sample_format {
        SampleFormat::Float => r.into_samples::<f32>().map(|s| s.unwrap().into()).collect(),
        SampleFormat::Int => r
            .into_samples::<i32>()
            .map(|s| f64::from(s.unwrap()) / scale)
            .collect(),
    }
}

#[test]
fn neutral_render_keeps_length_format_and_timing() {
    let dir = dir("neutral");
    let formats = [
        (16, SampleFormat::Int),
        (24, SampleFormat::Int),
        (32, SampleFormat::Int),
        (32, SampleFormat::Float),
    ];
    // Shorter than, near and longer than the processing block.
    for (bits, format) in formats {
        for frames in [0, 1, 1024, 5000] {
            let (input, output) = (dir.join("in.wav"), dir.join("out.wav"));
            write_tone(&input, bits, format, frames);
            let run = ngboom(&[
                "render",
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--force",
            ]);
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
            let (a, b) = (read(&input), read(&output));
            assert_eq!(a.len(), b.len());
            assert_eq!(
                WavReader::open(&output).unwrap().spec(),
                WavReader::open(&input).unwrap().spec()
            );
            let error = a
                .iter()
                .zip(&b)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max);
            assert!(error < 1e-4, "{bits} {format:?} {frames}: {error}");
        }
    }
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        2,
        "temporary files left behind"
    );
}

#[test]
fn speaker_layout_is_kept() {
    let dir = dir("layout");
    let (input, output) = (dir.join("in.wav"), dir.join("out.wav"));
    let spec = WavSpec {
        channels: 6,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut w = WavWriter::create(&input, spec).unwrap();
    (0..600).for_each(|i| w.write_sample(i as i16).unwrap());
    w.finalize().unwrap();
    let mut wav = std::fs::read(&input).unwrap();
    // 5.1 with side instead of back speakers.
    wav[40..44].copy_from_slice(&0x60Fu32.to_le_bytes());
    // Another chunk before the format chunk.
    wav.splice(12..12, *b"note\x04\0\0\0abcd");
    let riff_size = wav.len() as u32 - 8;
    wav[4..8].copy_from_slice(&riff_size.to_le_bytes());
    std::fs::write(&input, wav).unwrap();

    let run = ngboom(&["render", input.to_str().unwrap(), output.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    let wav = std::fs::read(&output).unwrap();
    assert_eq!(wav[40..44], 0x60Fu32.to_le_bytes());
    assert_eq!(read(&output).len(), 600);
}

/// 24-bit samples in 32-bit containers, after a chunk of odd size.
#[test]
fn padded_samples_and_odd_chunks_are_read_correctly() {
    let dir = dir("padded");
    let (input, output) = (dir.join("in.wav"), dir.join("out.wav"));
    let mut wav = b"RIFF\0\0\0\0WAVEnote\x03\0\0\0abc\0fmt \x28\0\0\0".to_vec();
    wav.extend([0xFE, 0xFF, 1, 0]);
    wav.extend(48_000u32.to_le_bytes());
    wav.extend(192_000u32.to_le_bytes());
    wav.extend([4, 0, 32, 0, 22, 0, 24, 0, 4, 0, 0, 0, 1, 0]);
    wav.extend([0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    wav.extend(b"data");
    wav.extend(4_000u32.to_le_bytes());
    let samples: Vec<i32> = (0..1000)
        .map(|i| ((tone(i, 0) * 2f64.powi(23)) as i32) << 8)
        .collect();
    wav.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    let size = wav.len() as u32 - 8;
    wav[4..8].copy_from_slice(&size.to_le_bytes());
    std::fs::write(&input, &wav).unwrap();

    let run = ngboom(&["render", input.to_str().unwrap(), output.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    let out = std::fs::read(&output).unwrap();
    assert_eq!(out[12..60], wav[24..72], "format chunk");
    let back = out[out.len() - 4_000..].chunks_exact(4);
    for (a, b) in samples.iter().zip(back) {
        let b = i32::from_le_bytes(b.try_into().unwrap());
        assert_eq!(b & 0xFF, 0);
        assert!((a - b).abs() <= 1 << 12, "{a} {b}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_stays_a_link() {
    let dir = dir("link");
    let (input, real, link) = (dir.join("in.wav"), dir.join("real.wav"), dir.join("l.wav"));
    write_tone(&input, 16, SampleFormat::Int, 100);
    std::fs::write(&real, b"old").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let args = ["render", input.to_str().unwrap(), link.to_str().unwrap()];
    assert!(!ngboom(&args).status.success(), "needs --force");
    assert_eq!(std::fs::read(&real).unwrap(), b"old");
    assert!(ngboom(&[&args[..], &["--force"]].concat()).status.success());
    assert!(link.is_symlink());
    assert_eq!(read(&real).len(), 200);
}

#[test]
fn files_are_protected() {
    let dir = dir("protected");
    let (input, output) = (dir.join("in.wav"), dir.join("out.wav"));
    write_tone(&input, 16, SampleFormat::Int, 100);
    let original = std::fs::read(&input).unwrap();
    let (i, o) = (input.to_str().unwrap(), output.to_str().unwrap());

    std::fs::write(&output, b"keep").unwrap();
    assert!(!ngboom(&["render", i, o]).status.success());
    assert_eq!(std::fs::read(&output).unwrap(), b"keep");

    assert!(!ngboom(&["render", i, i, "--force"]).status.success());
    #[cfg(unix)]
    {
        let link = dir.join("link.wav");
        std::fs::hard_link(&input, &link).unwrap();
        assert!(
            !ngboom(&["render", i, link.to_str().unwrap(), "--force"])
                .status
                .success()
        );
        std::fs::remove_file(link).unwrap();
    }
    assert_eq!(std::fs::read(&input).unwrap(), original);

    // A failing render keeps the old output and leaves nothing new.
    let broken = dir.join("broken.wav");
    std::fs::write(&broken, &original[..original.len() - 50]).unwrap();
    let b = broken.to_str().unwrap();
    assert!(!ngboom(&["render", b, o, "--force"]).status.success());
    assert_eq!(std::fs::read(&output).unwrap(), b"keep");
    let fresh = dir.join("fresh.wav");
    assert!(
        !ngboom(&["render", b, fresh.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
}

#[test]
fn information_commands() {
    let help = ngboom(&["--help"]);
    assert!(help.status.success() && help.stdout.starts_with(b"Usage:"));
    assert!(ngboom(&["--version"]).stdout.starts_with(b"ngboom "));
    let presets = String::from_utf8(ngboom(&["presets"]).stdout).unwrap();
    assert_eq!(presets.lines().count(), ngboom_core::presets::PRESETS.len());
    assert!(!ngboom(&[]).status.success());
    assert!(!ngboom(&["nonsense"]).status.success());
}

#[test]
fn boost_is_settled_from_the_first_frame_and_limited() {
    let dir = dir("boost");
    let (input, output) = (dir.join("in.wav"), dir.join("out.wav"));
    write_tone(&input, 32, SampleFormat::Float, 20_000);
    let (i, o) = (input.to_str().unwrap(), output.to_str().unwrap());

    assert!(ngboom(&["render", i, o, "--boost", "6"]).status.success());
    let gain = 10f64.powf(6.0 / 20.0);
    for (a, b) in read(&input).iter().zip(read(&output)) {
        assert!((a * gain - b).abs() < 1e-3, "{a} {b}");
    }

    let run = ngboom(&["render", i, o, "--force", "--boost=24", "--ceiling=-3"]);
    assert!(run.status.success());
    let peak = read(&output).iter().fold(0.0, |m: f64, v| m.max(v.abs()));
    let ceiling = 10f64.powf(-3.0 / 20.0);
    assert!((0.5 * ceiling..ceiling + 1e-4).contains(&peak), "{peak}");
}
