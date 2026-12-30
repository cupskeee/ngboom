//! Turns termination signals into a flag, so that the session is closed before exit.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopped() -> bool {
    STOP.load(Relaxed)
}

pub fn install() {
    extern "C" fn on_signal(signal: libc::c_int) {
        STOP.store(true, Relaxed);
        // A second signal ends the process even if shutdown hangs.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, handler) };
    }
    // A suspended process would keep system audio muted without playing it.
    unsafe { libc::signal(libc::SIGTSTP, libc::SIG_IGN) };
}
