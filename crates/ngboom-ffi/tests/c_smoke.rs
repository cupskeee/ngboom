//! Compiles a C program against the header and static library, then runs it.
#![cfg(unix)]
use std::path::Path;
use std::process::Command;

#[test]
fn c_program_links_and_runs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    // Built here because where Cargo puts libraries during a test run is not a stable interface.
    let release = !cfg!(debug_assertions);
    let status = Command::new(env!("CARGO"))
        .args(["build", "--lib", "--locked", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(tmp.join("c-smoke"))
        .args(release.then_some("--release"))
        .env_remove("CARGO_BUILD_TARGET")
        .status()
        .unwrap();
    assert!(status.success());
    let profile = if release { "release" } else { "debug" };
    let lib = tmp.join("c-smoke").join(profile).join("libngboom_ffi.a");
    assert!(lib.exists(), "{} is missing", lib.display());

    let out = tmp.join("ngboom-c-smoke");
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
