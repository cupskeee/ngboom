//! Offline WAV processing.
use crate::options::RenderOptions;
use crate::signals;
use crate::wav::{Reader, Writer};
use ngboom_core::{Engine, Error, math::gain_to_db};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};

const BLOCK: usize = 1024;

pub fn render(options: &RenderOptions) -> Result<String, String> {
    let settings = options.tuning.settings()?;
    let input = options.input.display();
    let file = File::open(&options.input).map_err(|e| format!("{input}: {e}"))?;
    let reader = Reader::new(BufReader::new(file)).map_err(|e| format!("{input}: {e}"))?;
    let format = reader.format.clone();
    let mut engine =
        Engine::new(format.sample_rate as f32, format.channels.into()).map_err(|e| match e {
            Error::UnsupportedSampleRate => format!("unsupported rate {} Hz", format.sample_rate),
            Error::UnsupportedChannelCount => format!("unsupported {} channels", format.channels),
        })?;
    engine.set_settings(&settings);
    // Start with the final gains instead of ramping to them.
    engine.reset();

    signals::install();
    let output = resolve_link(&options.output)?;
    let target = Target::create(&options.input, &output, options.force)?;
    let shown = options.output.display();
    let file = File::create(&target.temp).map_err(|e| format!("{shown}: {e}"))?;
    let mut writer = Writer::new(BufWriter::new(file), format, reader.data_bytes_left())
        .map_err(|e| format!("{shown}: {e}"))?;
    let summary = process(reader, &mut writer, &mut engine)?;
    writer.finish().map_err(|e| format!("{shown}: {e}"))?;
    target.commit(&output)?;

    Ok(format!(
        "{shown}: {} frames, peak {:.1} dBFS, limiter {:.1} dB, {} frames of latency removed\n",
        summary.frames,
        gain_to_db(summary.peak),
        summary.reduction,
        engine.latency_frames()
    ))
}

/// Renaming over a symbolic link would replace the link instead of the file it points to.
fn resolve_link(output: &Path) -> Result<PathBuf, String> {
    if output.is_symlink() {
        let target = output.canonicalize();
        return target.map_err(|e| format!("{}: broken link: {e}", output.display()));
    }
    Ok(output.to_path_buf())
}

/// A temporary file beside the output, renamed over it once complete, so a failed render
/// leaves no broken file and keeps the one it would have replaced.
struct Target {
    temp: PathBuf,
    /// An empty file created at the output path to reserve the name.
    claimed: Option<PathBuf>,
}

impl Target {
    fn create(input: &Path, output: &Path, force: bool) -> Result<Self, String> {
        let shown = output.display();
        if same_file(input, output) {
            return Err(format!("{shown}: output is the input file"));
        }
        let name = output
            .file_name()
            .ok_or(format!("{shown}: not a file name"))?;
        let mut temp = std::ffi::OsString::from(".");
        temp.push(name);
        temp.push(format!(".{}.tmp", std::process::id()));
        let temp = output.with_file_name(temp);

        let new = |path: &Path| OpenOptions::new().write(true).create_new(true).open(path);
        let claimed = match new(output) {
            Ok(_) => Some(output.to_path_buf()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !force {
                    return Err(format!("{shown} exists; use --force to replace it"));
                }
                if fs::metadata(output).is_ok_and(|m| !m.is_file()) {
                    return Err(format!("{shown}: not a regular file"));
                }
                None
            }
            Err(e) => return Err(format!("{shown}: {e}")),
        };
        // Built before the temporary file exists, so an error below still removes the claim.
        let mut target = Self {
            temp: PathBuf::new(),
            claimed,
        };
        new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        target.temp = temp;
        Ok(target)
    }

    fn commit(mut self, output: &Path) -> Result<(), String> {
        fs::rename(&self.temp, output).map_err(|e| format!("{}: {e}", output.display()))?;
        self.claimed = None;
        self.temp = PathBuf::new();
        Ok(())
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        for path in [Some(&self.temp), self.claimed.as_ref()]
            .into_iter()
            .flatten()
        {
            if !path.as_os_str().is_empty() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b)) {
        use std::os::unix::fs::MetadataExt;
        return (a.dev(), a.ino()) == (b.dev(), b.ino());
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

struct Summary {
    frames: usize,
    peak: f32,
    reduction: f32,
}

fn process(
    mut reader: Reader<impl Read + Seek>,
    writer: &mut Writer<impl Write>,
    engine: &mut Engine,
) -> Result<Summary, String> {
    let channels = usize::from(reader.format.channels);
    // Drop the delay at the start and flush it out with silence at the end.
    let mut skip = engine.latency_frames() * channels;
    let mut tail = skip;

    let size = BLOCK * channels;
    let mut block = Vec::with_capacity(size);
    let mut summary = Summary {
        frames: 0,
        peak: 0.0,
        reduction: 0.0,
    };
    loop {
        if signals::stopped() {
            return Err("interrupted".into());
        }
        block.clear();
        reader
            .read(size, &mut block)
            .map_err(|e| format!("input: {e}"))?;
        let silence = tail.min(size - block.len());
        tail -= silence;
        block.resize(block.len() + silence, 0.0);
        if block.is_empty() {
            break;
        }
        engine.process(&mut block);
        summary.reduction = summary.reduction.min(engine.gain_reduction_db());

        let skipped = skip.min(block.len());
        skip -= skipped;
        let done = &block[skipped..];
        summary.peak = done.iter().fold(summary.peak, |p, s| p.max(s.abs()));
        writer.write(done).map_err(|e| format!("output: {e}"))?;
        summary.frames += done.len() / channels;
    }
    Ok(summary)
}
