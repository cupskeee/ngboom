use crate::MAX_BANDS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum EqLayout {
    /// 10 octave-spaced bands, 31.5 Hz to 16 kHz.
    #[default]
    Ten = 0,
    /// 31 third-octave bands, 20 Hz to 20 kHz.
    ThirtyOne = 1,
}

impl EqLayout {
    pub const fn band_count(self) -> usize {
        match self {
            EqLayout::Ten => 10,
            EqLayout::ThirtyOne => 31,
        }
    }
}

/// Everything the user can change. Plain data, cheap to copy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub bypass: bool,
    /// Gain before the EQ, -24..=24 dB.
    pub preamp_db: f32,
    /// Gain after the EQ and before the limiter, 0..=24 dB.
    pub boost_db: f32,
    pub eq_enabled: bool,
    pub eq_layout: EqLayout,
    /// -20..=20 dB per band; entries past `eq_layout.band_count()` are ignored.
    pub eq_gains_db: [f32; MAX_BANDS],
    pub limiter_enabled: bool,
    /// Peak ceiling, -12..=0 dBFS.
    pub ceiling_db: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            bypass: false,
            preamp_db: 0.0,
            boost_db: 0.0,
            eq_enabled: true,
            eq_layout: EqLayout::Ten,
            eq_gains_db: [0.0; MAX_BANDS],
            limiter_enabled: true,
            ceiling_db: -1.0,
        }
    }
}

impl Settings {
    /// Clamp every field to its documented range; non-finite values become the default.
    pub fn sanitized(mut self) -> Self {
        fn fix(v: f32, lo: f32, hi: f32, default: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        }
        self.preamp_db = fix(self.preamp_db, -24.0, 24.0, 0.0);
        self.boost_db = fix(self.boost_db, 0.0, 24.0, 0.0);
        self.ceiling_db = fix(self.ceiling_db, -12.0, 0.0, -1.0);
        for g in &mut self.eq_gains_db {
            *g = fix(*g, -20.0, 20.0, 0.0);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_clamps_and_replaces() {
        let mut s = Settings {
            preamp_db: f32::NAN,
            boost_db: 99.0,
            ceiling_db: f32::NEG_INFINITY,
            ..Settings::default()
        };
        s.eq_gains_db[0] = -99.0;
        s.eq_gains_db[30] = f32::INFINITY;
        let s = s.sanitized();
        assert_eq!((s.preamp_db, s.boost_db, s.ceiling_db), (0.0, 24.0, -1.0));
        assert_eq!((s.eq_gains_db[0], s.eq_gains_db[30]), (-20.0, 0.0));
        assert_eq!(Settings::default().sanitized(), Settings::default());
    }
}
