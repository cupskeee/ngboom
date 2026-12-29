mod bench;
mod options;
mod render;
mod run;
mod signals;
mod wav;

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

const HELP: &str = "\
Usage:
  ngboom run [options]                  process system audio (macOS 14.2+)
  ngboom render IN.wav OUT.wav [options]  process a file offline
  ngboom presets                        list the built-in EQ presets
  ngboom bench                          measure processing speed
  ngboom --help | --version

Options for run and render:
  --boost DB       gain after the EQ, 0 to 24 (default 0)
  --preamp DB      gain before the EQ, -24 to 24 (default 0)
  --preset ID      EQ preset, see 'ngboom presets'
  --eq G1,G2,...   10 or 31 EQ gains, -20 to 20 dB
  --bands 10|31    EQ resolution (default 10, or the length of --eq)
  --ceiling DB     limiter ceiling, -12 to 0 (default -1)
  --no-limiter     turn the limiter off
  --bypass         pass audio through unchanged

Options for run:
  --seconds N      stop after N seconds
  --config FILE    settings file, applied again whenever it changes

Options for render:
  --force          replace OUT.wav if it exists

A settings file has one 'key = value' per line and overrides the command line.
Keys: boost, preamp, preset, eq, bands, ceiling, limiter (on/off), bypass (on/off).
'#' starts a comment.
";

fn main() -> ExitCode {
    match dispatch(std::env::args_os().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(io::stderr(), "ngboom: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Unlike `print!`, a closed pipe is not a panic.
fn print(text: &str) -> Result<(), String> {
    match io::stdout().write_all(text.as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn dispatch(args: Vec<OsString>) -> Result<(), String> {
    let mut args = args.into_iter();
    let command = args.next().unwrap_or_default();
    let command = command.to_string_lossy();
    let rest: Vec<OsString> = args.collect();
    if rest
        .iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--help" || a == "-h")
    {
        return print(HELP);
    }
    match &*command {
        "--help" | "-h" | "help" => print(HELP),
        "--version" | "-V" => print(concat!("ngboom ", env!("CARGO_PKG_VERSION"), "\n")),
        "run" => run::run(options::parse_run(rest)?),
        "render" => print(&render::render(&options::parse_render(rest)?)?),
        "presets" | "bench" if !rest.is_empty() => Err(format!("'{command}' takes no arguments")),
        "presets" => print(&preset_list()),
        "bench" => bench::bench(print),
        "" => Err("no command given; try 'ngboom --help'".into()),
        other => Err(format!("unknown command '{other}'; try 'ngboom --help'")),
    }
}

fn preset_list() -> String {
    ngboom_core::presets::PRESETS
        .iter()
        .map(|p| format!("{:<16} {}\n", p.id, p.name))
        .collect()
}
