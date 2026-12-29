//! Built-in presets, written for this project.
use crate::{EqLayout, MAX_BANDS, eq::band_frequencies};

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    /// Gains for the 10-band layout.
    pub gains_db: [f32; 10],
}

const fn preset(id: &'static str, name: &'static str, gains_db: [f32; 10]) -> Preset {
    Preset { id, name, gains_db }
}

#[rustfmt::skip]
pub static PRESETS: &[Preset] = &[
    //                                          31    63   125   250   500    1k    2k    4k    8k   16k
    preset("flat", "Flat",                   [ 0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0]),
    preset("bass", "Bass Lift",              [ 4.5,  4.5,  3.5,  1.5,  0.0,  0.0,  0.0,  0.0,  0.0,  0.0]),
    preset("treble", "Treble Lift",          [ 0.0,  0.0,  0.0,  0.0,  0.0,  0.5,  1.5,  2.5,  3.5,  4.0]),
    preset("vocal", "Vocal",                 [-2.5, -2.0, -1.0, -0.5,  0.5,  2.0,  3.0,  2.5,  1.0,  0.0]),
    preset("rock", "Rock",                   [ 2.5,  3.0,  2.0,  0.0, -1.0, -0.5,  1.0,  2.5,  2.5,  2.0]),
    preset("pop", "Pop",                     [ 1.0,  2.0,  1.5,  0.0, -0.5,  0.5,  1.5,  2.0,  2.0,  1.5]),
    preset("jazz", "Jazz",                   [ 1.5,  2.0,  1.5,  1.0, -0.5, -0.5,  0.0,  1.0,  1.5,  2.0]),
    preset("classical", "Classical",         [ 1.0,  1.0,  0.5,  0.0,  0.0,  0.0, -0.5,  0.5,  1.5,  2.0]),
    preset("electronic", "Electronic",       [ 4.0,  4.0,  2.0,  0.0, -1.5, -0.5,  0.5,  1.5,  3.0,  3.0]),
    preset("hip-hop", "Hip-Hop",             [ 4.0,  4.5,  2.5,  1.0, -1.0, -0.5,  0.5,  1.0,  1.5,  1.5]),
    preset("acoustic", "Acoustic",           [ 0.5,  1.0,  2.0,  1.0,  0.0,  0.5,  1.0,  2.0,  2.0,  1.5]),
    preset("spoken", "Spoken Word",          [-6.0, -4.0, -1.5, -1.0,  0.5,  2.0,  3.5,  3.0,  0.5, -1.0]),
    preset("late-night", "Late Night",       [-5.0, -4.0, -2.0,  0.0,  1.0,  1.5,  1.5,  0.5, -1.0, -2.0]),
    preset("small-speakers", "Small Speakers", [-6.0, -3.0, 2.0, 3.0,  1.0,  0.0,  0.5,  1.0,  2.0,  2.0]),
];

pub fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

impl Preset {
    /// Gains for either layout; 31-band values are interpolated over log-frequency.
    pub fn gains_for(&self, layout: EqLayout) -> [f32; MAX_BANDS] {
        let mut gains = [0.0; MAX_BANDS];
        for (gain, &freq) in gains.iter_mut().zip(band_frequencies(layout)) {
            *gain = self.gain_at(freq);
        }
        gains
    }

    fn gain_at(&self, freq: f32) -> f32 {
        let centres = band_frequencies(EqLayout::Ten);
        let above = centres.partition_point(|&c| c <= freq);
        if above == 0 {
            return self.gains_db[0];
        }
        if above == centres.len() {
            return self.gains_db[above - 1];
        }
        let (f0, f1) = (centres[above - 1], centres[above]);
        let (g0, g1) = (self.gains_db[above - 1], self.gains_db[above]);
        g0 + (g1 - g0) * libm::log2f(freq / f0) / libm::log2f(f1 / f0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_found_in_any_case() {
        for (i, p) in PRESETS.iter().enumerate() {
            assert!(PRESETS[..i].iter().all(|q| q.id != p.id));
            assert_eq!(find(&p.id.to_uppercase()).unwrap().name, p.name);
        }
        assert!(find("missing").is_none());
    }

    #[test]
    fn gains_are_conservative() {
        assert!(PRESETS[0].gains_db == [0.0; 10]);
        for g in PRESETS.iter().flat_map(|p| p.gains_db) {
            assert!((-6.0..=6.0).contains(&g));
        }
    }

    #[test]
    fn layouts_agree_at_shared_centres() {
        for p in PRESETS {
            let ten = p.gains_for(EqLayout::Ten);
            assert_eq!(ten[..10], p.gains_db);
            assert_eq!(ten[10..], [0.0; MAX_BANDS - 10]);
            let fine = p.gains_for(EqLayout::ThirtyOne);
            for (i, g) in p.gains_db.iter().enumerate() {
                assert_eq!(fine[2 + 3 * i], *g);
            }
            for (i, w) in fine[2..30].windows(2).enumerate() {
                let (a, b) = (p.gains_db[i / 3], p.gains_db[(i / 3 + 1).min(9)]);
                for g in w {
                    assert!(*g >= a.min(b) - 1e-5 && *g <= a.max(b) + 1e-5);
                }
            }
        }
    }
}
