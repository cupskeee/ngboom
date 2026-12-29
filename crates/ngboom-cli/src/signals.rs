//! Turns termination signals into a flag, so destructors run before exit.
use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

#[cfg(unix)]
pub fn install() {
    extern "C" fn on_signal(signal: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
        // A second signal ends the process even if shutdown hangs.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            // Keep signals ignored that the parent ignored, as nohup does.
            if libc::signal(signal, handler) == libc::SIG_IGN {
                libc::signal(signal, libc::SIG_IGN);
            }
        }
    }
}

/// A suspended process would keep system audio muted without playing it.
#[cfg(unix)]
pub fn ignore_suspend() {
    unsafe { libc::signal(libc::SIGTSTP, libc::SIG_IGN) };
}

#[cfg(windows)]
pub fn install() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn on_event(_event: u32) -> i32 {
        // 1 means handled. A second Ctrl-C falls through and ends the process.
        i32::from(!STOP.swap(true, Ordering::Relaxed))
    }
    unsafe { SetConsoleCtrlHandler(Some(on_event), 1) };
}

#[cfg(not(any(unix, windows)))]
pub fn install() {}
#[cfg(not(unix))]
pub fn ignore_suspend() {}
