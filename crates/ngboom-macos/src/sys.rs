//! Minimal Core Audio, CoreFoundation and Objective-C bindings, plus RAII owners for HAL objects.
use crate::Error;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Acquire};
use std::time::Duration;

pub type ObjectId = u32;
pub type IoProc = unsafe extern "C" fn(
    ObjectId,
    *const c_void,
    *const AudioBufferList,
    *const c_void,
    *mut AudioBufferList,
    *const c_void,
    *mut c_void,
) -> i32;
type Id = *mut c_void;
type CfRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioBuffer {
    pub channels: u32,
    pub bytes: u32,
    pub data: *mut c_void,
}

/// Variable length: `count` buffers follow `first`.
#[repr(C)]
pub struct AudioBufferList {
    pub count: u32,
    pub first: [AudioBuffer; 1],
}

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamFormat {
    pub sample_rate: f64,
    pub format: u32,
    pub flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels: u32,
    pub bits: u32,
    pub reserved: u32,
}

impl StreamFormat {
    /// Native-endian packed or non-interleaved 32-bit float PCM.
    pub fn is_f32(&self) -> bool {
        const FLOAT: u32 = 1;
        const BIG_ENDIAN: u32 = 2;
        self.format == code(b"lpcm")
            && self.flags & (FLOAT | BIG_ENDIAN) == FLOAT
            && self.bits == 32
    }
}

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

pub const fn code(c: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*c)
}

pub const SYSTEM: ObjectId = 1;
pub const GLOBAL: u32 = code(b"glob");
pub const INPUT: u32 = code(b"inpt");
pub const OUTPUT: u32 = code(b"outp");

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn AudioHardwareCreateAggregateDevice(description: CfRef, device: *mut ObjectId) -> i32;
    fn AudioHardwareDestroyAggregateDevice(device: ObjectId) -> i32;
    fn AudioDeviceCreateIOProcID(
        device: ObjectId,
        proc_: IoProc,
        client: *mut c_void,
        id: *mut Option<IoProc>,
    ) -> i32;
    fn AudioDeviceDestroyIOProcID(device: ObjectId, id: IoProc) -> i32;
    fn AudioDeviceStart(device: ObjectId, id: IoProc) -> i32;
    fn AudioDeviceStop(device: ObjectId, id: IoProc) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(value: CfRef);
    fn CFStringCreateWithBytes(
        allocator: CfRef,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> CfRef;
    fn CFStringGetCString(string: CfRef, buf: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFNumberCreate(allocator: CfRef, kind: isize, value: *const c_void) -> CfRef;
    fn CFArrayCreate(
        allocator: CfRef,
        values: *const CfRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CfRef;
    fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CfRef;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
    fn objc_release(object: Id);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_len: *mut usize,
        new: *mut c_void,
        new_len: usize,
    ) -> i32;
    fn confstr(name: i32, buf: *mut c_char, len: usize) -> usize;
    fn flock(fd: i32, operation: i32) -> i32;
}

pub fn check(status: i32, what: &str) -> Result<(), Error> {
    if status == 0 {
        return Ok(());
    }
    let bytes = status.to_be_bytes();
    if bytes.iter().all(|b| (b' '..=b'~').contains(b)) {
        let text = String::from_utf8_lossy(&bytes);
        Err(Error(format!("{what} failed: '{text}' ({status})")))
    } else {
        Err(Error(format!("{what} failed: {status}")))
    }
}

// ---- Properties ----

/// # Safety
/// Any byte pattern the HAL writes must be a valid value of the type.
pub unsafe trait Plain: Copy + Default {}
unsafe impl Plain for u32 {}
unsafe impl Plain for usize {}
unsafe impl Plain for f64 {}
unsafe impl Plain for [u32; 2] {}
unsafe impl Plain for StreamFormat {}

fn address(selector: &[u8; 4], scope: u32) -> Address {
    Address {
        selector: code(selector),
        scope,
        element: 0,
    }
}

fn describe(object: ObjectId, selector: &[u8; 4]) -> String {
    let selector = String::from_utf8_lossy(selector);
    format!("reading '{selector}' of audio object {object}")
}

fn get_qualified<T: Plain>(
    object: ObjectId,
    selector: &[u8; 4],
    scope: u32,
    qualifier: &[u8],
) -> Result<T, Error> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address(selector, scope),
            qualifier.len() as u32,
            qualifier.as_ptr().cast(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    check(status, &describe(object, selector))?;
    if size as usize != size_of::<T>() {
        let what = describe(object, selector);
        return Err(Error(format!("{what} returned {size} bytes")));
    }
    Ok(value)
}

pub fn get<T: Plain>(object: ObjectId, selector: &[u8; 4], scope: u32) -> Result<T, Error> {
    get_qualified(object, selector, scope, &[])
}

/// Stream objects of a device in one direction, in IOProc order.
pub fn streams(device: ObjectId, scope: u32) -> Result<Vec<ObjectId>, Error> {
    objects(device, b"stm#", scope)
}

fn objects(device: ObjectId, selector: &[u8; 4], scope: u32) -> Result<Vec<ObjectId>, Error> {
    let addr = address(selector, scope);
    let mut size = 0;
    let status = unsafe { AudioObjectGetPropertyDataSize(device, &addr, 0, null(), &mut size) };
    check(status, &describe(device, selector))?;
    let mut ids = vec![0; size as usize / size_of::<ObjectId>()];
    if ids.is_empty() {
        return Ok(ids);
    }
    let mut size = size_of_val(ids.as_slice()) as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(device, &addr, 0, null(), &mut size, ids.as_mut_ptr().cast())
    };
    check(status, &describe(device, selector))?;
    ids.truncate(size as usize / size_of::<ObjectId>());
    Ok(ids)
}

fn get_string(object: ObjectId, selector: &[u8; 4]) -> Result<Cf, Error> {
    let value: usize = get(object, selector, GLOBAL)?;
    Cf::new(value as CfRef)
}

/// An output device's lasting identifier and the name people see.
pub fn output(device: ObjectId) -> crate::Output {
    let text = |selector| get_string(device, selector).ok()?.to_text();
    crate::Output {
        uid: text(b"uid ").unwrap_or_default(),
        name: text(b"lnam").unwrap_or_else(|| "this output".into()),
    }
}

/// By default the HAL delivers its notifications through the main run loop, so a program that
/// never runs one would keep seeing stale device properties. NULL gives the HAL its own thread.
pub fn use_hal_notification_thread() {
    let run_loop: CfRef = null();
    let size = size_of::<CfRef>() as u32;
    let addr = address(b"rnlp", GLOBAL);
    // Best effort: the property is deprecated and may stop existing.
    let _ = unsafe {
        AudioObjectSetPropertyData(SYSTEM, &addr, 0, null(), size, (&raw const run_loop).cast())
    };
}

pub fn default_output_device() -> Result<ObjectId, Error> {
    match get(SYSTEM, b"dOut", GLOBAL)? {
        0 => Err(Error("there is no default output device".into())),
        id => Ok(id),
    }
}

pub fn own_process_object() -> Result<ObjectId, Error> {
    let pid = std::process::id().to_ne_bytes();
    match get_qualified(SYSTEM, b"id2p", GLOBAL, &pid)? {
        // Going on would tap our own output and feed back.
        0 => Err(Error("Core Audio does not list this process".into())),
        id => Ok(id),
    }
}

/// Whether another process has audio output running, even if it plays silence.
pub fn others_playing() -> bool {
    let Ok(own) = own_process_object() else {
        return false;
    };
    let processes = objects(SYSTEM, b"prs#", GLOBAL).unwrap_or_default();
    let mut others = processes.into_iter().filter(|&p| p != own);
    others.any(|p| get::<u32>(p, b"piro", GLOBAL).is_ok_and(|running| running != 0))
}

// ---- OS version ----

pub fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    Some((major, minor))
}

pub fn require_supported_os() -> Result<(), Error> {
    let mut buf = [0u8; 32];
    let mut len = buf.len() - 1;
    let name = c"kern.osproductversion";
    let status = unsafe {
        sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            null_mut(),
            0,
        )
    };
    let text = CStr::from_bytes_until_nul(&buf)
        .ok()
        .and_then(|s| s.to_str().ok())
        .unwrap_or("");
    match parse_version(text) {
        Some(v) if status == 0 && v >= (14, 2) => Ok(()),
        Some(_) if status == 0 => Err(Error(format!(
            "macOS 14.2 or later is required, this is macOS {text}"
        ))),
        _ => Err(Error("cannot determine the macOS version".into())),
    }
}

/// Weak lookup: linking these directly would stop the program from loading before macOS 14.2.
fn symbol(name: &CStr) -> Result<*mut c_void, Error> {
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    let ptr = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
    if ptr.is_null() {
        let name = name.to_string_lossy();
        return Err(Error(format!("{name} is missing; macOS 14.2 is required")));
    }
    Ok(ptr)
}

// ---- Single instance ----

/// Held by at most one session per user. Two would capture and mute each other. The kernel
/// releases the lock when the process dies, however it dies.
pub struct InstanceLock(#[allow(dead_code)] File);

impl InstanceLock {
    pub fn acquire() -> Result<Self, Error> {
        Self::at(&user_cache_dir()?.join("io.github.ngboom.lock"))
    }

    fn at(path: &Path) -> Result<Self, Error> {
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        let fail = |e: io::Error| Error(format!("{}: {e}", path.display()));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(fail)?;
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
            return Ok(Self(file));
        }
        match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::WouldBlock => {
                Err(Error("Ngboom is already running".into()))
            }
            e => Err(fail(e)),
        }
    }
}

/// Unlike `TMPDIR` this does not depend on the environment, and unlike the temporary directory
/// it is not swept while a long session runs, which would let a second instance start.
fn user_cache_dir() -> Result<PathBuf, Error> {
    const CS_DARWIN_USER_CACHE_DIR: i32 = 65538;
    let mut buf = [0u8; 1024];
    let len = unsafe { confstr(CS_DARWIN_USER_CACHE_DIR, buf.as_mut_ptr().cast(), buf.len()) };
    if !(2..=buf.len()).contains(&len) {
        return Err(Error("cannot find the user's cache directory".into()));
    }
    Ok(OsStr::from_bytes(&buf[..len - 1]).into())
}

// ---- CoreFoundation ----

struct Cf(CfRef);

const UTF8: u32 = 0x0800_0100;

impl Cf {
    fn new(value: CfRef) -> Result<Self, Error> {
        if value.is_null() {
            return Err(Error("CoreFoundation returned no object".into()));
        }
        Ok(Self(value))
    }
    fn string(s: &str) -> Result<Self, Error> {
        Self::new(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
    }
    /// The text of a string of up to 1 KB.
    fn to_text(&self) -> Option<String> {
        let mut buf = [0u8; 1024];
        let size = buf.len() as isize;
        let done = unsafe { CFStringGetCString(self.0, buf.as_mut_ptr().cast(), size, UTF8) };
        let text = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
        (done != 0).then(|| text.to_owned())
    }
    fn number(n: u32) -> Result<Self, Error> {
        const SINT64: isize = 4;
        let n = i64::from(n);
        Self::new(unsafe { CFNumberCreate(null(), SINT64, (&raw const n).cast()) })
    }
    fn array(items: &[&Cf]) -> Result<Self, Error> {
        let refs: Vec<CfRef> = items.iter().map(|i| i.0).collect();
        let len = refs.len() as isize;
        Self::new(unsafe {
            CFArrayCreate(null(), refs.as_ptr(), len, &raw const kCFTypeArrayCallBacks)
        })
    }
    fn dictionary(entries: &[(&str, &Cf)]) -> Result<Self, Error> {
        let keys = entries
            .iter()
            .map(|(k, _)| Cf::string(k))
            .collect::<Result<Vec<_>, _>>()?;
        let key_refs: Vec<CfRef> = keys.iter().map(|k| k.0).collect();
        let values: Vec<CfRef> = entries.iter().map(|(_, v)| v.0).collect();
        Self::new(unsafe {
            CFDictionaryCreate(
                null(),
                key_refs.as_ptr(),
                values.as_ptr(),
                values.len() as isize,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

// ---- Objective-C ----

struct Pool(*mut c_void);

impl Pool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

struct TapDescription(Id);

impl TapDescription {
    /// Private stereo mix of every process except `excluded`. With `mute` those processes are
    /// silent at the source while we read the tap; otherwise they stay audible.
    /// With `only`, a device identifier, it is instead what they send to that device's first
    /// stream, in the format of that stream.
    fn new(excluded: ObjectId, mute: bool, only: Option<&Cf>) -> Result<Self, Error> {
        const UNMUTED: isize = 0;
        const MUTED_WHEN_TAPPED: isize = 2;
        let excluded = Cf::array(&[&Cf::number(excluded)?])?;
        let name = Cf::string("Ngboom")?;
        unsafe {
            let class = objc_getClass(c"CATapDescription".as_ptr());
            if class.is_null() {
                return Err(Error("CATapDescription is not available".into()));
            }
            let send = objc_msgSend as unsafe extern "C" fn();
            let alloc: extern "C" fn(Id, *const c_void) -> Id = std::mem::transmute(send);
            let init: extern "C" fn(Id, *const c_void, CfRef) -> Id = std::mem::transmute(send);
            let init_device: extern "C" fn(Id, *const c_void, CfRef, CfRef, isize) -> Id =
                std::mem::transmute(send);
            let set_object: extern "C" fn(Id, *const c_void, CfRef) = std::mem::transmute(send);
            let set_integer: extern "C" fn(Id, *const c_void, isize) = std::mem::transmute(send);
            let set_bool: extern "C" fn(Id, *const c_void, i8) = std::mem::transmute(send);

            // NSArray, NSNumber and NSString are toll-free bridged with their CF types.
            let new = alloc(class, sel_registerName(c"alloc".as_ptr()));
            let object = match only {
                None => init(
                    new,
                    sel_registerName(c"initStereoGlobalTapButExcludeProcesses:".as_ptr()),
                    excluded.0,
                ),
                Some(device) => init_device(
                    new,
                    sel_registerName(c"initExcludingProcesses:andDeviceUID:withStream:".as_ptr()),
                    excluded.0,
                    device.0,
                    0,
                ),
            };
            if object.is_null() {
                return Err(Error("cannot create a tap description".into()));
            }
            set_object(object, sel_registerName(c"setName:".as_ptr()), name.0);
            set_bool(object, sel_registerName(c"setPrivate:".as_ptr()), 1);
            let set_mute = sel_registerName(c"setMuteBehavior:".as_ptr());
            let behavior = if mute { MUTED_WHEN_TAPPED } else { UNMUTED };
            set_integer(object, set_mute, behavior);
            Ok(Self(object))
        }
    }
}

impl Drop for TapDescription {
    fn drop(&mut self) {
        unsafe { objc_release(self.0) }
    }
}

// ---- Owners ----

pub struct Tap(pub ObjectId);

impl Tap {
    /// Everything the Mac plays, mixed to stereo, at a rate that macOS chooses.
    pub fn global(excluded: ObjectId, mute: bool) -> Result<Self, Error> {
        Self::new(excluded, mute, None)
    }

    /// Only what is played on `device`, in the format of its first output stream.
    pub fn on_device(excluded: ObjectId, mute: bool, device: ObjectId) -> Result<Self, Error> {
        Self::new(excluded, mute, Some(&get_string(device, b"uid ")?))
    }

    fn new(excluded: ObjectId, mute: bool, only: Option<&Cf>) -> Result<Self, Error> {
        let create = symbol(c"AudioHardwareCreateProcessTap")?;
        // Never create what could not be destroyed.
        symbol(c"AudioHardwareDestroyProcessTap")?;
        let _pool = Pool::new();
        let description = TapDescription::new(excluded, mute, only)?;
        let mut id = 0;
        let status = unsafe {
            let create: unsafe extern "C" fn(Id, *mut ObjectId) -> i32 =
                std::mem::transmute(create);
            create(description.0, &mut id)
        };
        check(status, "creating the system audio tap")?;
        if id == 0 {
            return Err(Error("the system audio tap was not created".into()));
        }
        Ok(Self(id))
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        if let Ok(destroy) = symbol(c"AudioHardwareDestroyProcessTap") {
            unsafe {
                let destroy: unsafe extern "C" fn(ObjectId) -> i32 = std::mem::transmute(destroy);
                destroy(self.0);
            }
        }
    }
}

pub struct Aggregate(pub ObjectId);

impl Aggregate {
    /// Private device: `output` is the clock, the tap is resampled to follow it.
    pub fn new(output: ObjectId, tap: &Tap, uid: &str) -> Result<Self, Error> {
        let output_uid = get_string(output, b"uid ")?;
        let tap_uid = get_string(tap.0, b"tuid")?;
        let description = Self::description(&output_uid, &tap_uid, uid)?;
        let mut id = 0;
        let status = unsafe { AudioHardwareCreateAggregateDevice(description.0, &mut id) };
        check(status, "creating the private aggregate device")?;
        if id == 0 {
            let message = "the private aggregate device was not created";
            return Err(Error(message.into()));
        }
        Ok(Self(id))
    }

    fn description(output_uid: &Cf, tap_uid: &Cf, uid: &str) -> Result<Cf, Error> {
        let one = Cf::number(1)?;
        let sub_device = Cf::dictionary(&[("uid", output_uid)])?;
        let sub_tap = Cf::dictionary(&[("uid", tap_uid), ("drift", &one)])?;
        Cf::dictionary(&[
            ("uid", &Cf::string(uid)?),
            ("name", &Cf::string("Ngboom")?),
            ("private", &one),
            ("master", output_uid),
            ("subdevices", &Cf::array(&[&sub_device])?),
            ("taps", &Cf::array(&[&sub_tap])?),
        ])
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        unsafe { AudioHardwareDestroyAggregateDevice(self.0) };
    }
}

/// A registered IOProc and the context the HAL passes to it.
pub struct Io<C> {
    device: ObjectId,
    id: IoProc,
    context: *mut C,
    inside: Arc<AtomicBool>,
}

// The context is only touched by the IO thread, and freed after the IOProc is gone.
unsafe impl<C: Send> Send for Io<C> {}
unsafe impl<C: Send> Sync for Io<C> {}

impl<C: Send> Io<C> {
    /// # Safety
    /// `callback` must treat its client pointer as a `*mut C`, keep `inside` true while it runs
    /// and touch nothing of the context after clearing it.
    pub unsafe fn new(
        device: ObjectId,
        callback: IoProc,
        context: Box<C>,
        inside: Arc<AtomicBool>,
    ) -> Result<Self, Error> {
        let context = Box::into_raw(context);
        let mut id = None;
        let status =
            unsafe { AudioDeviceCreateIOProcID(device, callback, context.cast(), &mut id) };
        match (check(status, "registering the audio callback"), id) {
            (Ok(()), Some(id)) => Ok(Self {
                device,
                id,
                context,
                inside,
            }),
            (result, _) => {
                drop(unsafe { Box::from_raw(context) });
                result?;
                Err(Error("the audio callback was not registered".into()))
            }
        }
    }

    /// Enable only input stream `enabled` of `count`, so the output device's own microphone
    /// is never opened.
    pub fn use_only_input(&self, enabled: usize, count: usize) -> Result<(), Error> {
        let (data, size) = stream_usage(self.id as usize, enabled, count);
        let status = unsafe {
            AudioObjectSetPropertyData(
                self.device,
                &address(b"suse", INPUT),
                0,
                null(),
                size,
                data.as_ptr().cast(),
            )
        };
        check(status, "disabling the output device's own inputs")
    }

    pub fn start(&self) -> Result<(), Error> {
        let status = unsafe { AudioDeviceStart(self.device, self.id) };
        check(status, "starting the audio device")
    }
}

impl<C> Drop for Io<C> {
    fn drop(&mut self) {
        unsafe {
            // Stopping an IOProc that never started is harmless, so the result says nothing.
            AudioDeviceStop(self.device, self.id);
            // The headers do not promise that a running callback has returned by now. If the HAL
            // or a callback may still use the context, leak it instead of freeing it.
            if AudioDeviceDestroyIOProcID(self.device, self.id) == 0 && has_left(&self.inside) {
                drop(Box::from_raw(self.context));
            }
        }
    }
}

/// Waits up to 100 ms for the callback to return.
fn has_left(inside: &AtomicBool) -> bool {
    (0..50).any(|_| {
        // Sleep first: a callback that was only just entered may not have set the flag yet.
        std::thread::sleep(Duration::from_millis(2));
        !inside.load(Acquire)
    })
}

/// `AudioHardwareIOProcStreamUsage`: pointer, u32 count, then one u32 flag per stream.
fn stream_usage(proc_id: usize, enabled: usize, count: usize) -> (Vec<u64>, u32) {
    let words: Vec<u32> = std::iter::once(count as u32)
        .chain((0..count).map(|i| u32::from(i == enabled)))
        .collect();
    let mut data = vec![proc_id as u64];
    data.extend(words.chunks(2).map(|pair| {
        let high = pair.get(1).copied().unwrap_or(0);
        u64::from(pair[0]) | u64::from(high) << 32
    }));
    (data, (8 + words.len() * 4) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn CFEqual(a: CfRef, b: CfRef) -> u8;
        fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("14.2"), Some((14, 2)));
        assert_eq!(parse_version("27.2.1"), Some((27, 2)));
        assert_eq!(parse_version("15"), Some((15, 0)));
        assert_eq!(parse_version(""), None);
        assert!(parse_version("14.10").unwrap() >= (14, 2));
        assert!(parse_version("13.9").unwrap() < (14, 2));
    }

    #[test]
    fn layouts_match_the_headers() {
        assert_eq!(size_of::<StreamFormat>(), 40);
        assert_eq!(size_of::<AudioBuffer>(), 16);
        assert_eq!(std::mem::offset_of!(AudioBufferList, first), 8);
    }

    #[test]
    fn strings_come_back() {
        for text in ["", "Rama\u{2019}s AirPods", "\u{30d8}\u{30c3}\u{30c9}"] {
            assert_eq!(Cf::string(text).unwrap().to_text().as_deref(), Some(text));
        }
        assert_eq!(Cf::string(&"x".repeat(2000)).unwrap().to_text(), None);
    }

    #[test]
    fn stream_usage_layout() {
        let (data, size) = stream_usage(0xabcd, 1, 2);
        assert_eq!(size, 20);
        assert_eq!(data, [0xabcd, 2, 1]);
    }

    #[test]
    fn status_text() {
        assert!(check(0, "x").is_ok());
        let e = check(code(b"!obj") as i32, "x").unwrap_err();
        assert!(e.0.contains("!obj"));
        assert!(check(-50, "x").unwrap_err().0.contains("-50"));
    }

    // Builds the description object only; no tap is created.
    #[test]
    fn tap_description() {
        require_supported_os().unwrap();
        let _pool = Pool::new();
        let muted = TapDescription::new(42, true, None).unwrap();
        let audible = TapDescription::new(42, false, None).unwrap();
        for (description, behavior) in [(muted, 2), (audible, 0)] {
            unsafe {
                let send = objc_msgSend as unsafe extern "C" fn();
                let integer: extern "C" fn(Id, *const c_void) -> isize = std::mem::transmute(send);
                let boolean: extern "C" fn(Id, *const c_void) -> i8 = std::mem::transmute(send);
                let flag =
                    |name: &CStr| boolean(description.0, sel_registerName(name.as_ptr())) != 0;
                let mute = sel_registerName(c"isMuted".as_ptr());
                assert_eq!(integer(description.0, mute), behavior);
                assert!(flag(c"isPrivate"));
                assert!(flag(c"isExclusive"));
                assert!(flag(c"isMixdown"));
                assert!(!flag(c"isMono"));
                // Excluding any other process would feed our own output back.
                let object: extern "C" fn(Id, *const c_void) -> CfRef = std::mem::transmute(send);
                let excluded = object(description.0, sel_registerName(c"processes".as_ptr()));
                let expected = Cf::array(&[&Cf::number(42).unwrap()]).unwrap();
                assert_eq!(CFEqual(excluded, expected.0), 1);
            }
        }
        symbol(c"AudioHardwareCreateProcessTap").unwrap();
        symbol(c"AudioHardwareDestroyProcessTap").unwrap();
    }

    #[test]
    fn aggregate_is_private_and_follows_the_output_device() {
        let (output, tap) = (Cf::string("out").unwrap(), Cf::string("tap").unwrap());
        let description = Aggregate::description(&output, &tap, "x").unwrap();
        let one = Cf::number(1).unwrap();
        for (key, expected) in [("private", &one), ("master", &output)] {
            let key = Cf::string(key).unwrap();
            unsafe {
                let value = CFDictionaryGetValue(description.0, key.0);
                assert!(!value.is_null() && CFEqual(value, expected.0) == 1);
            }
        }
    }

    #[test]
    fn only_one_instance_at_a_time() {
        let path = std::env::temp_dir().join(format!("ngboom-lock-{}", std::process::id()));
        let first = InstanceLock::at(&path).unwrap();
        let error = InstanceLock::at(&path).err().unwrap();
        assert!(error.0.contains("already running"), "{error}");
        drop(first);
        InstanceLock::at(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(user_cache_dir().unwrap().is_dir());
    }

    #[test]
    fn waits_for_a_running_callback() {
        let inside = AtomicBool::new(true);
        assert!(!has_left(&inside), "a stuck callback keeps its context");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(10));
                inside.store(false, std::sync::atomic::Ordering::Release);
            });
            assert!(has_left(&inside));
        });
    }
}
