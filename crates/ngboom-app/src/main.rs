//! Ngboom in the menu bar.
//!
//! `ngboom-app` shows the icon and runs the audio session. Clicking the icon starts
//! `ngboom-app panel X Y HEIGHT` as a second process that ends when the panel closes, which
//! gives back the 50 to 170 MB that drawing a window takes. The two talk over pipes, one line
//! of text per message.
#[cfg(target_os = "macos")]
mod audio;
#[cfg(target_os = "macos")]
mod demo;
#[cfg(target_os = "macos")]
mod host;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod logo;
#[cfg(target_os = "macos")]
mod model;
#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
mod signals;
#[cfg(target_os = "macos")]
mod theme;
#[cfg(target_os = "macos")]
mod tray;
#[cfg(target_os = "macos")]
mod window;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("ngboom-app only works on macOS so far; the ngboom command works here");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = if args.first().is_some_and(|a| a == "panel") {
        window::run(&args[1..])
    } else {
        menu_bar(&args)
    };
    if let Err(e) = result {
        eprintln!("ngboom: {e}");
        std::process::exit(1);
    }
}

/// `--demo` uses made-up sound and keeps no settings. `--seconds N` quits after that time.
#[cfg(target_os = "macos")]
fn menu_bar(args: &[String]) -> Result<(), String> {
    use std::time::Duration;

    let (mut world, mut limit) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => world = Some(demo::Shared::default()),
            "--seconds" => {
                let seconds = args.next().and_then(|s| s.parse().ok());
                limit = seconds.and_then(|s| Duration::try_from_secs_f64(s).ok());
                limit.ok_or("--seconds: expected a number")?;
            }
            _ => return Err(format!("unknown option '{arg}'")),
        }
    }
    let (open, file, _lock) = match &world {
        Some(world) => (demo::open(world.clone()), None, None),
        None => {
            let home = std::env::home_dir().ok_or("cannot find the home folder")?;
            let folder = home.join("Library/Application Support/Ngboom");
            let lock = only_one(&folder)?;
            (
                audio::system(),
                Some(folder.join("settings.conf")),
                Some(lock),
            )
        }
    };
    signals::install();
    tray::run(world, |notify| host::Host::start(file, open, limit, notify));
    Ok(())
}

/// A second copy would show a second icon and fight over the settings.
#[cfg(target_os = "macos")]
fn only_one(folder: &std::path::Path) -> Result<std::fs::File, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", folder.display());
    std::fs::create_dir_all(folder).map_err(fail)?;
    let file = std::fs::File::create(folder.join("lock")).map_err(fail)?;
    file.try_lock().map_err(|_| "Ngboom is already running")?;
    Ok(file)
}
