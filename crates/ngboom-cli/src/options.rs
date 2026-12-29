//! Command-line and settings-file parsing.
use ngboom_core::{EqLayout, MAX_BANDS, Settings, presets};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// User choices; `None` means not given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tuning {
    boost: Option<f32>,
    preamp: Option<f32>,
    ceiling: Option<f32>,
    preset: Option<String>,
    eq: Option<Vec<f32>>,
    bands: Option<EqLayout>,
    limiter: Option<bool>,
    bypass: Option<bool>,
}

fn number(key: &str, value: &str, lo: f32, hi: f32) -> Result<f32, String> {
    match value.trim().parse::<f32>() {
        Ok(v) if (lo..=hi).contains(&v) => Ok(v),
        _ => Err(format!(
            "{key}: expected a number from {lo} to {hi}, got '{value}'"
        )),
    }
}

fn switch(key: &str, value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{key}: expected on or off, got '{value}'")),
    }
}

impl Tuning {
    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "boost" => self.boost = Some(number(key, value, 0.0, 24.0)?),
            "preamp" => self.preamp = Some(number(key, value, -24.0, 24.0)?),
            "ceiling" => self.ceiling = Some(number(key, value, -12.0, 0.0)?),
            "limiter" => self.limiter = Some(switch(key, value)?),
            "bypass" => self.bypass = Some(switch(key, value)?),
            "bands" => {
                self.bands = Some(match value {
                    "10" => EqLayout::Ten,
                    "31" => EqLayout::ThirtyOne,
                    _ => return Err(format!("bands: expected 10 or 31, got '{value}'")),
                })
            }
            "preset" => {
                if presets::find(value).is_none() {
                    return Err(format!("unknown preset '{value}'; see 'ngboom presets'"));
                }
                self.preset = Some(value.into());
            }
            "eq" => {
                let gains = value
                    .split(',')
                    .map(|v| number(key, v, -20.0, 20.0))
                    .collect::<Result<Vec<_>, _>>()?;
                if !matches!(gains.len(), 10 | 31) {
                    return Err(format!("eq: expected 10 or 31 gains, got {}", gains.len()));
                }
                self.eq = Some(gains);
            }
            _ => return Err(format!("unknown setting '{key}'")),
        }
        Ok(())
    }

    pub fn from_file(text: &str) -> Result<Self, String> {
        let mut tuning = Self::default();
        for (i, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            line.split_once('=')
                .ok_or_else(|| "expected key = value".to_string())
                .and_then(|(key, value)| tuning.set(key.trim(), value.trim()))
                .map_err(|e| format!("line {}: {e}", i + 1))?;
        }
        Ok(tuning)
    }

    /// `self` with everything given in `top` replaced.
    pub fn overridden_by(&self, top: &Tuning) -> Tuning {
        // An EQ curve replaces the whole curve below it, whichever way either was given.
        let curve = if top.eq.is_some() || top.preset.is_some() {
            top
        } else {
            self
        };
        let below = if top.eq.is_some() { None } else { self.bands };
        Tuning {
            boost: top.boost.or(self.boost),
            preamp: top.preamp.or(self.preamp),
            ceiling: top.ceiling.or(self.ceiling),
            preset: curve.preset.clone(),
            eq: curve.eq.clone(),
            bands: top.bands.or(below),
            limiter: top.limiter.or(self.limiter),
            bypass: top.bypass.or(self.bypass),
        }
    }

    pub fn settings(&self) -> Result<Settings, String> {
        let base = Settings::default();
        let mut layout = self.bands.unwrap_or_default();
        let mut gains = [0.0; MAX_BANDS];
        match (&self.eq, &self.preset) {
            (Some(_), Some(_)) => return Err("use either eq or preset, not both".into()),
            (Some(eq), None) => {
                let given = if eq.len() == 10 {
                    EqLayout::Ten
                } else {
                    EqLayout::ThirtyOne
                };
                if self.bands.is_some_and(|b| b != given) {
                    return Err(format!("bands does not match the {} eq gains", eq.len()));
                }
                layout = given;
                gains[..eq.len()].copy_from_slice(eq);
            }
            (None, Some(id)) => {
                let preset = presets::find(id).ok_or_else(|| format!("unknown preset '{id}'"))?;
                gains = preset.gains_for(layout);
            }
            (None, None) => {}
        }
        Ok(Settings {
            bypass: self.bypass.unwrap_or(base.bypass),
            preamp_db: self.preamp.unwrap_or(base.preamp_db),
            boost_db: self.boost.unwrap_or(base.boost_db),
            eq_layout: layout,
            eq_gains_db: gains,
            limiter_enabled: self.limiter.unwrap_or(base.limiter_enabled),
            ceiling_db: self.ceiling.unwrap_or(base.ceiling_db),
            ..base
        })
    }
}

#[derive(Debug, Default)]
pub struct RunOptions {
    pub tuning: Tuning,
    pub seconds: Option<Duration>,
    pub config: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct RenderOptions {
    pub tuning: Tuning,
    pub input: PathBuf,
    pub output: PathBuf,
    pub force: bool,
}

/// Handles the shared options. `extra` gets every other one and returns false if it is unknown;
/// its second argument fetches the option's value.
fn parse(
    args: Vec<OsString>,
    mut extra: impl FnMut(&str, &mut dyn FnMut() -> Result<OsString, String>) -> Result<bool, String>,
) -> Result<(Tuning, Vec<PathBuf>), String> {
    let mut tuning = Tuning::default();
    let mut paths = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            paths.extend(args.by_ref().map(PathBuf::from));
            break;
        }
        let Some(option) = arg.to_str().filter(|a| a.starts_with('-')) else {
            paths.push(arg.into());
            continue;
        };
        let (name, mut inline) = match option.split_once('=') {
            Some((name, value)) => (name, Some(OsString::from(value))),
            None => (option, None),
        };
        let mut value = || {
            inline
                .take()
                .or_else(|| args.next())
                .ok_or(format!("{name} needs a value"))
        };
        match name {
            "--no-limiter" => tuning.set("limiter", "off")?,
            "--bypass" => tuning.set("bypass", "on")?,
            "--boost" | "--preamp" | "--preset" | "--eq" | "--bands" | "--ceiling" => {
                tuning.set(&name[2..], &value()?.to_string_lossy())?
            }
            _ => {
                if !extra(name, &mut value)? {
                    return Err(format!("unknown option '{name}'; try 'ngboom --help'"));
                }
            }
        }
        if inline.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    tuning.settings()?;
    Ok((tuning, paths))
}

pub fn parse_run(args: Vec<OsString>) -> Result<RunOptions, String> {
    let mut options = RunOptions::default();
    let (tuning, paths) = parse(args, |name, value| {
        match name {
            "--config" => options.config = Some(value()?.into()),
            "--seconds" => {
                let seconds = value()?
                    .to_str()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| *v > 0.0)
                    .and_then(|v| Duration::try_from_secs_f64(v).ok());
                options.seconds =
                    Some(seconds.ok_or("--seconds: expected a number greater than 0")?);
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if let Some(path) = paths.first() {
        return Err(format!("unexpected argument '{}'", path.display()));
    }
    options.tuning = tuning;
    Ok(options)
}

pub fn parse_render(args: Vec<OsString>) -> Result<RenderOptions, String> {
    let mut force = false;
    let (tuning, paths) = parse(args, |name, _| {
        force |= name == "--force";
        Ok(name == "--force")
    })?;
    let Ok([input, output]) = <[PathBuf; 2]>::try_from(paths) else {
        return Err("render needs exactly one input and one output file".into());
    };
    Ok(RenderOptions {
        tuning,
        input,
        output,
        force,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    #[test]
    fn run_defaults_are_neutral() {
        let options = parse_run(vec![]).unwrap();
        assert_eq!(options.tuning.settings().unwrap(), Settings::default());
        assert_eq!(options.tuning.settings().unwrap().boost_db, 0.0);
    }

    #[test]
    fn options_are_applied() {
        let line = "--boost 6 --preamp -3 --eq=-1,2,3,4,5,6,7,8,9,10 --ceiling -2 --no-limiter \
                    --bypass --seconds 1.5 --config a.conf";
        let options = parse_run(args(line)).unwrap();
        let s = options.tuning.settings().unwrap();
        assert_eq!((s.boost_db, s.preamp_db, s.ceiling_db), (6.0, -3.0, -2.0));
        assert_eq!(
            (s.eq_layout, s.eq_gains_db[0], s.eq_gains_db[9]),
            (EqLayout::Ten, -1.0, 10.0)
        );
        assert!(!s.limiter_enabled && s.bypass);
        assert_eq!(options.seconds, Some(Duration::from_millis(1500)));
        assert_eq!(options.config, Some("a.conf".into()));
    }

    #[test]
    fn bad_options_are_refused() {
        for line in [
            "--boost",
            "--boost 25",
            "--boost nan",
            "--preamp -inf",
            "--bands 12",
            "--eq 1,2,3",
            "--preset does-not-exist",
            "--eq 0,0,0,0,0,0,0,0,0,0 --bands 31",
            "--bypass=yes",
            "--seconds 0",
            "--seconds nan",
            "--seconds 1e300",
            "--force",
            "--what",
            "stray",
        ] {
            assert!(parse_run(args(line)).is_err(), "{line}");
        }
        assert!(parse_render(args("a.wav")).is_err());
        assert!(parse_render(args("a.wav b.wav --seconds 1")).is_err());
    }

    #[test]
    fn render_paths() {
        let options = parse_render(args("--force -- -a.wav b.wav")).unwrap();
        assert!(options.force);
        assert_eq!(options.input, PathBuf::from("-a.wav"));
    }

    #[test]
    fn file_overrides_command_line() {
        let base = parse_run(args("--boost 3 --preamp 1 --bands 31"))
            .unwrap()
            .tuning;
        let file = "# loud\nboost = 9 # dB\n\nlimiter=off\neq=1,1,1,1,1,1,1,1,1,1\n";
        let s = base
            .overridden_by(&Tuning::from_file(file).unwrap())
            .settings()
            .unwrap();
        assert_eq!(
            (s.boost_db, s.preamp_db, s.limiter_enabled),
            (9.0, 1.0, false)
        );
        assert_eq!((s.eq_layout, s.eq_gains_db[0]), (EqLayout::Ten, 1.0));

        let error = Tuning::from_file("boost=1\nloud").unwrap_err();
        assert!(error.starts_with("line 2:"), "{error}");
    }

    #[test]
    fn every_preset_is_usable() {
        for preset in presets::PRESETS {
            for bands in ["10", "31"] {
                let line = format!("--preset {} --bands {bands}", preset.id);
                let s = parse_run(args(&line)).unwrap().tuning.settings().unwrap();
                assert_eq!(s.eq_gains_db, preset.gains_for(s.eq_layout));
            }
        }
    }
}
