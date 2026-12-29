//! Compiles a C program against the header and static library, then runs it.
#![cfg(unix)]
use std::path::Path;
use std::process::Command;

#[test]
fn c_program_links_and_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe = std::env::current_exe().unwrap();
    // Cargo builds the static library next to this test before running it.
    let lib = exe.with_file_name("libngboom_ffi.a");
    assert!(lib.exists(), "{} is missing", lib.display());

    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ngboom-c-smoke");
    let cc = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let status = Command::new(cc)
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic", "-I"])
        .arg(root.join("include"))
        .arg(root.join("tests/smoke.c"))
        .arg(&lib)
        .args(["-lm", "-lpthread", "-ldl", "-o"])
        .arg(&out)
        .status()
        .expect("a C compiler is required");
    assert!(status.success());
    assert!(Command::new(&out).status().unwrap().success());
}
