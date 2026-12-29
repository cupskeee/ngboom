//! Lock-free settings hand-off from a control thread to the audio thread.
//!
//! A seqlock whose payload is itself made of atomics, so racing accesses are defined behaviour.
//! See Boehm, "Can Seqlocks Get Along With Programming Language Memory Models?" (2012).
use crate::{EqLayout, MAX_BANDS, Settings};
use core::sync::atomic::{AtomicU32, Ordering, fence};

const WORDS: usize = 4 + MAX_BANDS;

const BYPASS: u32 = 1;
const EQ_ENABLED: u32 = 2;
const LIMITER_ENABLED: u32 = 4;
const THIRTY_ONE: u32 = 8;

pub struct SharedSettings {
    /// Even: stable version. Odd: a write is in progress. Never 0, which means "nothing seen".
    version: AtomicU32,
    words: [AtomicU32; WORDS],
}

impl SharedSettings {
    pub fn new(initial: &Settings) -> Self {
        Self {
            version: AtomicU32::new(2),
            words: encode(initial).map(AtomicU32::new),
        }
    }

    /// Control side. Safe to call from several threads; may wait, so never call it on the audio thread.
    pub fn store(&self, settings: &Settings) {
        let words = encode(settings);
        let mut current = self.version.load(Ordering::Relaxed);
        loop {
            // The odd value doubles as the writer lock. Acquire pairs with the previous writer's
            // final Release, so our payload stores come after theirs.
            if current & 1 == 0 {
                match self.version.compare_exchange_weak(
                    current,
                    current + 1,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(seen) => current = seen,
                }
            } else {
                core::hint::spin_loop();
                current = self.version.load(Ordering::Relaxed);
            }
        }
        // Pairs with the reader's Acquire fence: whoever sees any store below also sees the
        // odd version, or a later one, in its second version load.
        fence(Ordering::Release);
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.version.store(next_version(current), Ordering::Release);
    }

    /// Audio side. Never waits: returns `Some` only for a complete value newer than `last_version`,
    /// and updates `last_version`. Start with `last_version = 0` to get the initial value.
    ///
    /// Makes one attempt; if a write is in progress it returns `None` and the next call catches up.
    /// Versions wrap, so exactly 2^31 - 1 stores between two calls would go unnoticed.
    pub fn load_if_changed(&self, last_version: &mut u32) -> Option<Settings> {
        // Acquire pairs with the writer's final Release: the payload is at least this new.
        let before = self.version.load(Ordering::Acquire);
        if before == *last_version || before & 1 == 1 {
            return None;
        }
        let words = core::array::from_fn(|i| self.words[i].load(Ordering::Relaxed));
        // Keeps the payload loads before the second version load.
        fence(Ordering::Acquire);
        if self.version.load(Ordering::Relaxed) != before {
            return None;
        }
        *last_version = before;
        Some(decode(&words))
    }
}

/// `current` is even. Skips 0 on wraparound.
fn next_version(current: u32) -> u32 {
    current.wrapping_add(2).max(2)
}

fn encode(s: &Settings) -> [u32; WORDS] {
    let flag = |on: bool, bit: u32| if on { bit } else { 0 };
    let mut words = [0; WORDS];
    words[0] = flag(s.bypass, BYPASS)
        | flag(s.eq_enabled, EQ_ENABLED)
        | flag(s.limiter_enabled, LIMITER_ENABLED)
        | flag(s.eq_layout == EqLayout::ThirtyOne, THIRTY_ONE);
    words[1] = s.preamp_db.to_bits();
    words[2] = s.boost_db.to_bits();
    words[3] = s.ceiling_db.to_bits();
    for (word, gain) in words[4..].iter_mut().zip(s.eq_gains_db) {
        *word = gain.to_bits();
    }
    words
}

fn decode(words: &[u32; WORDS]) -> Settings {
    let flag = |bit: u32| words[0] & bit != 0;
    Settings {
        bypass: flag(BYPASS),
        preamp_db: f32::from_bits(words[1]),
        boost_db: f32::from_bits(words[2]),
        eq_enabled: flag(EQ_ENABLED),
        eq_layout: if flag(THIRTY_ONE) {
            EqLayout::ThirtyOne
        } else {
            EqLayout::Ten
        },
        eq_gains_db: core::array::from_fn(|i| f32::from_bits(words[4 + i])),
        limiter_enabled: flag(LIMITER_ENABLED),
        ceiling_db: f32::from_bits(words[3]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Every field derives from `n`, so any mix of two values is detectable.
    fn pattern(n: u32) -> Settings {
        let v = n as f32;
        Settings {
            bypass: n & 1 != 0,
            preamp_db: v,
            boost_db: v + 0.25,
            eq_enabled: n & 2 != 0,
            eq_layout: if n & 4 != 0 {
                EqLayout::ThirtyOne
            } else {
                EqLayout::Ten
            },
            eq_gains_db: core::array::from_fn(|i| v + i as f32),
            limiter_enabled: n & 8 != 0,
            ceiling_db: -v,
        }
    }

    #[test]
    fn round_trips_every_field_once() {
        let shared = SharedSettings::new(&pattern(0));
        let mut last = 0;
        for n in 0..16 {
            shared.store(&pattern(n));
            assert_eq!(shared.load_if_changed(&mut last), Some(pattern(n)));
            assert_eq!(shared.load_if_changed(&mut last), None);
        }
    }

    #[test]
    fn initial_value_is_delivered() {
        let shared = SharedSettings::new(&pattern(5));
        assert_eq!(shared.load_if_changed(&mut 0), Some(pattern(5)));
    }

    #[test]
    fn reader_returns_at_once_during_a_write() {
        let shared = SharedSettings::new(&pattern(1));
        shared.version.store(3, Ordering::Relaxed);
        let mut last = 0;
        assert_eq!(shared.load_if_changed(&mut last), None);
        assert_eq!(last, 0);
    }

    #[test]
    fn version_wraps_past_the_reserved_zero() {
        let shared = SharedSettings::new(&pattern(0));
        shared.version.store(u32::MAX - 5, Ordering::Relaxed);
        let mut last = 0;
        for n in 0..8 {
            shared.store(&pattern(n));
            assert_eq!(shared.load_if_changed(&mut last), Some(pattern(n)));
            assert!(last != 0 && last & 1 == 0);
        }
    }

    #[test]
    fn no_torn_or_lost_values_under_contention() {
        const WRITERS: u32 = 3;
        const STORES: u32 = if cfg!(miri) { 50 } else { 200_000 };
        let shared = SharedSettings::new(&pattern(0));
        // Start near the top so the stress run also crosses the wraparound.
        shared.version.store(u32::MAX - 1_001, Ordering::Relaxed);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let mut last = 0;
                    let mut newest = [0; WRITERS as usize];
                    let mut seen = 0u32;
                    let mut check = |s: Settings| {
                        let n = s.preamp_db as u32;
                        assert_eq!(s, pattern(n), "torn read");
                        // Each writer's own values must arrive in order.
                        let newest = &mut newest[(n % WRITERS) as usize];
                        assert!(n >= *newest, "went back in time");
                        *newest = n;
                        seen += 1;
                    };
                    while !done.load(Ordering::Acquire) {
                        if let Some(s) = shared.load_if_changed(&mut last) {
                            check(s);
                        }
                    }
                    if let Some(s) = shared.load_if_changed(&mut last) {
                        check(s);
                    }
                    assert_eq!(last, shared.version.load(Ordering::Relaxed));
                    assert!(seen > 0);
                });
            }
            let writers: Vec<_> = (0..WRITERS)
                .map(|w| {
                    let shared = &shared;
                    scope.spawn(move || {
                        for i in 0..STORES {
                            shared.store(&pattern(i * WRITERS + w));
                            // Idle gaps of varying length let readers start between writes;
                            // back-to-back stores would hide a broken reader.
                            for _ in 0..i % 64 {
                                core::hint::spin_loop();
                            }
                        }
                    })
                })
                .collect();
            for w in writers {
                w.join().unwrap();
            }
            done.store(true, Ordering::Release);
        });
        // No store was lost: the version advanced once per store, skipping 0.
        let expected = (0..WRITERS * STORES).fold(u32::MAX - 1_001, |v, _| next_version(v));
        assert_eq!(shared.version.load(Ordering::Relaxed), expected);
    }
}
