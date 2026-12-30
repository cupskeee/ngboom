//! The user's choices. Both processes use this: the host keeps and saves them, the panel changes
//! its own copy and sends it back.
use ngboom_core::Settings;
use ngboom_core::presets::{self, Preset};

pub const BANDS: usize = 10;
/// Boost at "100%".
pub const NORMAL_BOOST_DB: f32 = 12.0;
pub const EXTRA_BOOST_DB: f32 = 24.0;
pub const MAX_BAND_DB: f32 = 12.0;
/// A boost above this is not carried over to another output.
const CARRIED_BOOST_DB: f32 = 6.0;

/// The last edited curve, and the preset it started from.
#[derive(Clone, Copy)]
pub struct Custom {
    pub preset: &'static Preset,
    pub gains: [f32; BANDS],
}

pub struct Model {
    pub on: bool,
    pub boost_db: f32,
    pub extra_boost: bool,
    pub ceiling_db: f32,
    pub preset: &'static Preset,
    pub gains: [f32; BANDS],
    pub custom: Option<Custom>,
    /// Equalizer off for as long as a button is held. Not saved.
    pub comparing: bool,
    /// Boost before an output change set it back, while the message is showing.
    pub boost_before_change: Option<f32>,
    /// Past the first screen, which explains the permission.
    pub welcomed: bool,
}

impl Default for Model {
    fn default() -> Self {
        let preset = presets::find("flat").expect("built in");
        Self {
            on: true,
            boost_db: 0.0,
            extra_boost: false,
            ceiling_db: -1.0,
            preset,
            gains: preset.gains_db,
            custom: None,
            comparing: false,
            boost_before_change: None,
            welcomed: false,
        }
    }
}

impl Model {
    pub fn settings(&self) -> Settings {
        let mut settings = Settings {
            bypass: !self.on,
            boost_db: self.boost_db,
            eq_enabled: !self.comparing,
            ceiling_db: self.ceiling_db,
            ..Settings::default()
        };
        settings.eq_gains_db[..BANDS].copy_from_slice(&self.gains);
        settings
    }

    pub fn edited(&self) -> bool {
        self.gains != self.preset.gains_db
    }

    /// The curve listed as "Custom": the one being edited, otherwise the last one that was.
    pub fn custom(&self) -> Option<Custom> {
        if self.edited() {
            Some(Custom {
                preset: self.preset,
                gains: self.gains,
            })
        } else {
            self.custom
        }
    }

    pub fn choose_custom(&mut self) {
        if let Some(c) = self.custom() {
            (self.preset, self.gains) = (c.preset, c.gains);
        }
    }

    /// Also undoes edits, which stay available as "Custom".
    pub fn choose(&mut self, preset: &'static Preset) {
        self.custom = self.custom();
        self.preset = preset;
        self.gains = preset.gains_db;
    }

    pub fn max_boost_db(&self) -> f32 {
        if self.extra_boost {
            EXTRA_BOOST_DB
        } else {
            NORMAL_BOOST_DB
        }
    }

    pub fn set_extra_boost(&mut self, allowed: bool) {
        self.extra_boost = allowed;
        self.boost_db = self.boost_db.min(self.max_boost_db());
    }

    pub fn output_changed(&mut self) {
        if self.boost_db > CARRIED_BOOST_DB {
            self.boost_before_change = Some(self.boost_db);
            self.boost_db = 0.0;
        }
    }

    pub fn undo_boost_change(&mut self) {
        if let Some(boost) = self.boost_before_change.take() {
            self.boost_db = boost.min(self.max_boost_db());
        }
    }

    /// One line for the pipe between the two processes.
    pub fn to_line(&self) -> String {
        format!("{}comparing = {}", self.to_text(), self.comparing).replace('\n', "|")
    }

    pub fn parse_line(line: &str) -> Self {
        Self::parse(&line.replace('|', "\n"))
    }

    pub fn to_text(&self) -> String {
        let gains: Vec<String> = self.gains.iter().map(f32::to_string).collect();
        let custom = self.custom.map_or(String::new(), |c| {
            let gains: Vec<String> = c.gains.iter().map(f32::to_string).collect();
            format!("custom = {};{}\n", c.preset.id, gains.join(","))
        });
        let before = self
            .boost_before_change
            .map_or(String::new(), |b| format!("before = {b}\n"));
        format!(
            "welcomed = {}\non = {}\nboost = {}\nextra = {}\nceiling = {}\npreset = {}\neq = {}\n{custom}{before}",
            self.welcomed,
            self.on,
            self.boost_db,
            self.extra_boost,
            self.ceiling_db,
            self.preset.id,
            gains.join(",")
        )
    }

    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        let mut gains = None;
        for (key, value) in text.lines().filter_map(|l| l.split_once(" = ")) {
            let number = value.parse::<f32>().ok().filter(|v| v.is_finite());
            match key {
                "on" => m.on = value == "true",
                "welcomed" => m.welcomed = value == "true",
                "comparing" => m.comparing = value == "true",
                "before" => m.boost_before_change = number,
                "extra" => m.extra_boost = value == "true",
                "boost" => m.boost_db = number.unwrap_or(0.0),
                "ceiling" => m.ceiling_db = number.unwrap_or(-1.0).clamp(-12.0, 0.0),
                "preset" => {
                    if let Some(p) = presets::find(value) {
                        m.choose(p);
                    }
                }
                "eq" => {
                    gains = parse_gains(value);
                }
                "custom" => {
                    m.custom = value.split_once(';').and_then(|(id, gains)| {
                        Some(Custom {
                            preset: presets::find(id)?,
                            gains: parse_gains(gains)?,
                        })
                    });
                }
                _ => {}
            }
        }
        if let Some(gains) = gains {
            m.gains = gains;
        }
        let max = m.max_boost_db();
        m.boost_db = m.boost_db.clamp(0.0, max);
        m.boost_before_change = m.boost_before_change.map(|b| b.clamp(0.0, max));
        m
    }
}

fn parse_gains(text: &str) -> Option<[f32; BANDS]> {
    let list: Vec<f32> = text.split(',').filter_map(|g| g.parse().ok()).collect();
    let gains = <[f32; BANDS]>::try_from(list).ok()?;
    Some(gains.map(|g| {
        if g.is_finite() {
            g.clamp(-MAX_BAND_DB, MAX_BAND_DB)
        } else {
            0.0
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loud_boost_is_set_back_on_a_new_output_and_can_be_undone() {
        let mut m = Model {
            boost_db: 9.0,
            ..Model::default()
        };
        m.output_changed();
        assert_eq!((m.boost_db, m.boost_before_change), (0.0, Some(9.0)));
        m.undo_boost_change();
        assert_eq!((m.boost_db, m.boost_before_change), (9.0, None));
        m.boost_db = 6.0;
        m.output_changed();
        assert_eq!((m.boost_db, m.boost_before_change), (6.0, None));
    }

    #[test]
    fn settings_survive_the_file_and_bad_files_are_harmless() {
        let mut m = Model {
            on: false,
            boost_db: 18.0,
            extra_boost: true,
            ..Model::default()
        };
        m.choose(presets::find("vocal").unwrap());
        m.gains[3] = -4.5;
        m.comparing = true;
        assert!(!Model::parse(&m.to_text()).comparing);
        let back = Model::parse_line(&m.to_line());
        assert!(back.comparing);
        assert_eq!(back.settings(), m.settings());
        assert_eq!(
            (back.on, back.boost_db, back.extra_boost),
            (false, 18.0, true)
        );
        assert_eq!(
            (back.preset.id, back.gains, back.edited()),
            ("vocal", m.gains, true)
        );

        let bad = Model::parse("boost = 99\neq = NaN,1,2\npreset = nope\nceiling = inf");
        assert_eq!(
            (bad.boost_db, bad.ceiling_db, bad.edited()),
            (12.0, -1.0, false)
        );
    }

    #[test]
    fn an_edited_curve_is_kept_as_custom() {
        let mut m = Model::default();
        assert!(m.custom().is_none());
        m.gains[3] = -7.0;
        let edited = m.gains;
        m.choose(presets::find("vocal").unwrap());
        m.choose(presets::find("flat").unwrap());
        assert!(!m.edited());

        let mut back = Model::parse(&m.to_text());
        back.choose_custom();
        assert_eq!((back.preset.id, back.gains), ("flat", edited));
        back.choose(back.preset);
        assert_eq!(back.custom().unwrap().gains, edited);
    }

    #[test]
    fn the_engine_gets_every_choice() {
        let mut m = Model {
            boost_db: 3.0,
            ceiling_db: -2.0,
            ..Model::default()
        };
        m.gains[9] = 5.0;
        let s = m.settings();
        assert_eq!((s.boost_db, s.ceiling_db), (3.0, -2.0));
        assert_eq!((s.eq_gains_db[9], s.eq_gains_db[10]), (5.0, 0.0));
        assert!(!s.bypass && s.eq_enabled && s.limiter_enabled);
        (m.on, m.comparing) = (false, true);
        assert!(m.settings().bypass && !m.settings().eq_enabled);
        m = Model::default();
        assert_eq!(m.settings(), Settings::default(), "neutral at first");
    }
}
