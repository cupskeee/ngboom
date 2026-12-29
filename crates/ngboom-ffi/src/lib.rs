//! C interface to ngboom-core. The contract is documented in `include/ngboom.h`.
use ngboom_core::{EqLayout, Error, MAX_BANDS, Settings, engine::Engine, presets};
use std::ffi::c_char;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub const NGBOOM_ABI_VERSION: u32 = 1;

pub const NGBOOM_OK: i32 = 0;
pub const NGBOOM_ERR_NULL: i32 = -1;
pub const NGBOOM_ERR_INVALID: i32 = -2;
pub const NGBOOM_ERR_SAMPLE_RATE: i32 = -3;
pub const NGBOOM_ERR_CHANNELS: i32 = -4;
pub const NGBOOM_ERR_NOT_FOUND: i32 = -5;
pub const NGBOOM_ERR_INTERNAL: i32 = -6;

const MAX_SETTINGS_SIZE: usize = 4096;
const MAX_ID_LEN: usize = 64;

/// Integers instead of `bool` and enums, so any bit pattern from C is a valid value to inspect.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NgboomSettings {
    pub size: u32,
    pub bypass: u32,
    pub preamp_db: f32,
    pub boost_db: f32,
    pub eq_enabled: u32,
    pub eq_layout: u32,
    pub eq_gains_db: [f32; MAX_BANDS],
    pub limiter_enabled: u32,
    pub ceiling_db: f32,
}

const SETTINGS_SIZE: usize = size_of::<NgboomSettings>();
const _: () = assert!(SETTINGS_SIZE == 156, "layout is part of the ABI");

impl From<&Settings> for NgboomSettings {
    fn from(s: &Settings) -> Self {
        Self {
            size: SETTINGS_SIZE as u32,
            bypass: s.bypass.into(),
            preamp_db: s.preamp_db,
            boost_db: s.boost_db,
            eq_enabled: s.eq_enabled.into(),
            eq_layout: s.eq_layout as u32,
            eq_gains_db: s.eq_gains_db,
            limiter_enabled: s.limiter_enabled.into(),
            ceiling_db: s.ceiling_db,
        }
    }
}

impl NgboomSettings {
    fn to_core(self) -> Option<Settings> {
        fn flag(v: u32) -> Option<bool> {
            match v {
                0 => Some(false),
                1 => Some(true),
                _ => None,
            }
        }
        let eq_layout = match self.eq_layout {
            0 => EqLayout::Ten,
            1 => EqLayout::ThirtyOne,
            _ => return None,
        };
        // Bands past the layout may hold anything.
        let mut eq_gains_db = [0.0; MAX_BANDS];
        let used = eq_layout.band_count();
        eq_gains_db[..used].copy_from_slice(&self.eq_gains_db[..used]);
        let scalars = [self.preamp_db, self.boost_db, self.ceiling_db];
        if !scalars.iter().chain(&eq_gains_db).all(|v| v.is_finite()) {
            return None;
        }
        Some(Settings {
            bypass: flag(self.bypass)?,
            preamp_db: self.preamp_db,
            boost_db: self.boost_db,
            eq_enabled: flag(self.eq_enabled)?,
            eq_layout,
            eq_gains_db,
            limiter_enabled: flag(self.limiter_enabled)?,
            ceiling_db: self.ceiling_db,
        })
    }
}

/// Opaque to C.
pub struct NgboomEngine {
    engine: Engine,
    channels: usize,
    /// Set after a caught panic: the engine state is suspect until a reset.
    faulted: bool,
}

fn guard(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(NGBOOM_ERR_INTERNAL)
}

/// # Safety
/// `handle` is null or a live handle not in use by another thread.
unsafe fn with_engine(handle: *mut NgboomEngine, f: impl FnOnce(&mut Engine, usize) -> i32) -> i32 {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return NGBOOM_ERR_NULL;
    };
    if h.faulted {
        return NGBOOM_ERR_INTERNAL;
    }
    match catch_unwind(AssertUnwindSafe(|| f(&mut h.engine, h.channels))) {
        Ok(status) => status,
        Err(_) => {
            h.faulted = true;
            NGBOOM_ERR_INTERNAL
        }
    }
}

/// # Safety
/// `p` is null or points to at least as many readable bytes as its `size` field says.
unsafe fn read_settings(p: *const NgboomSettings) -> Result<Settings, i32> {
    if p.is_null() {
        return Err(NGBOOM_ERR_NULL);
    }
    let size = unsafe { p.cast::<u32>().read_unaligned() } as usize;
    if !(SETTINGS_SIZE..=MAX_SETTINGS_SIZE).contains(&size) {
        return Err(NGBOOM_ERR_INVALID);
    }
    // A newer caller may use fields this version does not know: refuse rather than ignore them.
    let bytes = p.cast::<u8>();
    if (SETTINGS_SIZE..size).any(|i| unsafe { bytes.add(i).read() } != 0) {
        return Err(NGBOOM_ERR_INVALID);
    }
    let raw = unsafe { p.read_unaligned() };
    raw.to_core().ok_or(NGBOOM_ERR_INVALID)
}

#[unsafe(no_mangle)]
pub extern "C" fn ngboom_abi_version() -> u32 {
    NGBOOM_ABI_VERSION
}

/// # Safety
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_create(
    sample_rate: f32,
    channels: u32,
    out: *mut *mut NgboomEngine,
) -> i32 {
    if out.is_null() {
        return NGBOOM_ERR_NULL;
    }
    unsafe { out.write(std::ptr::null_mut()) };
    guard(|| {
        let channels = channels as usize;
        match Engine::new(sample_rate, channels) {
            Ok(engine) => {
                let handle = Box::new(NgboomEngine {
                    engine,
                    channels,
                    faulted: false,
                });
                unsafe { out.write(Box::into_raw(handle)) };
                NGBOOM_OK
            }
            Err(Error::UnsupportedSampleRate) => NGBOOM_ERR_SAMPLE_RATE,
            Err(Error::UnsupportedChannelCount) => NGBOOM_ERR_CHANNELS,
        }
    })
}

/// # Safety
/// `handle` is null or came from `ngboom_create` and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_destroy(handle: *mut NgboomEngine) {
    if !handle.is_null() {
        guard(|| {
            drop(unsafe { Box::from_raw(handle) });
            NGBOOM_OK
        });
    }
}

/// # Safety
/// `settings` is null or points to `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_settings_init(settings: *mut NgboomSettings, size: usize) -> i32 {
    if settings.is_null() {
        return NGBOOM_ERR_NULL;
    }
    if !(SETTINGS_SIZE..=MAX_SETTINGS_SIZE).contains(&size) {
        return NGBOOM_ERR_INVALID;
    }
    guard(|| {
        let mut value = NgboomSettings::from(&Settings::default());
        value.size = size as u32;
        unsafe {
            settings.cast::<u8>().write_bytes(0, size);
            settings.write_unaligned(value);
        }
        NGBOOM_OK
    })
}

/// # Safety
/// See `with_engine` and `read_settings`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_set_settings(
    handle: *mut NgboomEngine,
    settings: *const NgboomSettings,
) -> i32 {
    unsafe {
        with_engine(handle, |engine, _| match read_settings(settings) {
            Ok(s) => {
                engine.set_settings(&s);
                NGBOOM_OK
            }
            Err(status) => status,
        })
    }
}

/// # Safety
/// `interleaved` holds `frames * channels` samples that nothing else accesses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_process(
    handle: *mut NgboomEngine,
    interleaved: *mut f32,
    frames: usize,
) -> i32 {
    unsafe {
        with_engine(handle, |engine, channels| {
            if frames == 0 {
                return NGBOOM_OK;
            }
            if interleaved.is_null() {
                return NGBOOM_ERR_NULL;
            }
            let samples = match frames.checked_mul(channels) {
                Some(n) if n <= isize::MAX as usize / size_of::<f32>() => n,
                _ => return NGBOOM_ERR_INVALID,
            };
            if !interleaved.is_aligned() {
                return NGBOOM_ERR_INVALID;
            }
            engine.process(std::slice::from_raw_parts_mut(interleaved, samples));
            NGBOOM_OK
        })
    }
}

/// # Safety
/// See `with_engine`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_latency_frames(handle: *const NgboomEngine) -> u32 {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return 0;
    };
    catch_unwind(AssertUnwindSafe(|| h.engine.latency_frames() as u32)).unwrap_or(0)
}

/// # Safety
/// See `with_engine`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_gain_reduction_db(handle: *const NgboomEngine) -> f32 {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return 0.0;
    };
    catch_unwind(AssertUnwindSafe(|| h.engine.gain_reduction_db())).unwrap_or(0.0)
}

/// # Safety
/// See `with_engine`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_reset(handle: *mut NgboomEngine) -> i32 {
    if let Some(h) = unsafe { handle.as_mut() } {
        h.faulted = false;
    }
    unsafe {
        with_engine(handle, |engine, _| {
            engine.reset();
            NGBOOM_OK
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ngboom_preset_count() -> usize {
    presets::PRESETS.len()
}

/// # Safety
/// `buf` is null or has `capacity` writable bytes.
unsafe fn copy_text(text: Option<&str>, buf: *mut c_char, capacity: usize) -> usize {
    let text = text.unwrap_or("");
    if !buf.is_null() && capacity > 0 {
        let n = text.len().min(capacity - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buf.cast::<u8>(), n);
            buf.add(n).write(0);
        }
    }
    text.len()
}

/// # Safety
/// See `copy_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_preset_id(
    index: usize,
    buf: *mut c_char,
    capacity: usize,
) -> usize {
    unsafe { copy_text(presets::PRESETS.get(index).map(|p| p.id), buf, capacity) }
}

/// # Safety
/// See `copy_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_preset_name(
    index: usize,
    buf: *mut c_char,
    capacity: usize,
) -> usize {
    unsafe { copy_text(presets::PRESETS.get(index).map(|p| p.name), buf, capacity) }
}

/// # Safety
/// `id` is null or NUL-terminated; `settings` is null or an initialised, writable struct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ngboom_preset_apply(
    id: *const c_char,
    settings: *mut NgboomSettings,
) -> i32 {
    if id.is_null() {
        return NGBOOM_ERR_NULL;
    }
    guard(|| {
        let layout = match unsafe { read_settings(settings) } {
            Ok(s) => s.eq_layout,
            Err(status) => return status,
        };
        // Bounded, so a missing terminator cannot send us far past the string.
        let Some(len) = (0..=MAX_ID_LEN).find(|&i| unsafe { id.add(i).read() } == 0) else {
            return NGBOOM_ERR_NOT_FOUND;
        };
        let bytes = unsafe { std::slice::from_raw_parts(id.cast::<u8>(), len) };
        let Some(preset) = std::str::from_utf8(bytes).ok().and_then(presets::find) else {
            return NGBOOM_ERR_NOT_FOUND;
        };
        unsafe {
            (&raw mut (*settings).eq_gains_db).write_unaligned(preset.gains_for(layout));
            (&raw mut (*settings).eq_enabled).write_unaligned(1);
        }
        NGBOOM_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> NgboomSettings {
        NgboomSettings::from(&Settings::default())
    }

    #[test]
    fn settings_round_trip() {
        assert_eq!(defaults().to_core(), Some(Settings::default()));
    }

    #[test]
    fn bad_values_are_rejected() {
        let edits: [fn(&mut NgboomSettings); 9] = [
            |s| s.eq_layout = 2,
            |s| s.eq_layout = u32::MAX,
            |s| s.bypass = 2,
            |s| s.eq_enabled = 0xFFFF_FFFF,
            |s| s.limiter_enabled = 7,
            |s| s.boost_db = f32::NAN,
            |s| s.eq_gains_db[9] = f32::INFINITY,
            |s| (s.eq_layout, s.eq_gains_db[30]) = (1, f32::NAN),
            |s| s.size -= 1,
        ];
        for edit in edits {
            let mut s = defaults();
            edit(&mut s);
            assert_eq!(unsafe { read_settings(&s) }, Err(NGBOOM_ERR_INVALID));
        }
    }

    #[test]
    fn unused_bands_are_ignored() {
        let mut s = defaults();
        s.eq_gains_db[10..].fill(f32::NAN);
        assert_eq!(unsafe { read_settings(&s) }, Ok(Settings::default()));
    }

    #[test]
    fn larger_struct_needs_a_zero_tail() {
        #[repr(C)]
        struct Newer(NgboomSettings, [u32; 2]);
        let mut s = Newer(defaults(), [0; 2]);
        s.0.size = size_of::<Newer>() as u32;
        let p = (&raw const s).cast::<NgboomSettings>();
        assert!(unsafe { read_settings(p) }.is_ok());
        s.1[1] = 1;
        let p = (&raw const s).cast::<NgboomSettings>();
        assert_eq!(unsafe { read_settings(p) }, Err(NGBOOM_ERR_INVALID));
    }

    #[test]
    fn panic_faults_the_handle_until_reset() {
        let mut h = std::ptr::null_mut();
        unsafe {
            assert_eq!(ngboom_create(48_000.0, 2, &mut h), NGBOOM_OK);
            assert_eq!(with_engine(h, |_, _| panic!("test")), NGBOOM_ERR_INTERNAL);
            let mut buf = [0.0f32; 4];
            assert_eq!(ngboom_process(h, buf.as_mut_ptr(), 2), NGBOOM_ERR_INTERNAL);
            assert_eq!(ngboom_reset(h), NGBOOM_OK);
            assert_eq!(ngboom_process(h, buf.as_mut_ptr(), 2), NGBOOM_OK);
            ngboom_destroy(h);
        }
    }
}
