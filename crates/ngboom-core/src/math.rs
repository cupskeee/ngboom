/// Decibels to linear amplitude.
pub fn db_to_gain(db: f32) -> f32 {
    libm::powf(10.0, db / 20.0)
}

/// Linear amplitude to decibels, floored at -200 dB.
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * libm::log10f(gain.max(1e-10))
}

/// Deterministic white noise in -1..1 for tests (Marsaglia xorshift32).
#[cfg(test)]
pub(crate) struct Noise(u32);

#[cfg(test)]
impl Noise {
    pub(crate) fn new(seed: u32) -> Self {
        Self(seed | 1)
    }
    pub(crate) fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert_eq!(gain_to_db(1.0), 0.0);
        assert_eq!(gain_to_db(0.0), -200.0);
        assert_eq!(gain_to_db(f32::NAN), -200.0);
        for db in [-60.0, -12.0, -1.0, 6.0, 24.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-4);
        }
    }
}
