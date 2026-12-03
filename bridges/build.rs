//! Embeds builds of corridor's bridge, one per remote platform, named for its Rust target:
//!
//! - **the release's**, found in `builds/`: corridor's release CI cross-builds them and puts them there before
//!   publishing;
//! - **one for this machine**, when this crate is built inside corridor's repository: the workspace's
//!   `corridor-bridge`, built here by a nested `cargo build` into a target folder of its own, so a developer's client
//!   can install a bridge on this machine (`Target::local`) and on remotes like it. A release build in `builds/` for
//!   the same platform wins.
//!
//! The nested build builds corridor, and so this crate, again: [`NESTED`] tells that build to embed nothing.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

/// The targets whose release builds are embedded.
const TARGETS: [&str; 2] = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"];

/// Set for the nested build of the bridge, which must not build the bridge again.
const NESTED: &str = "CORRIDOR_BRIDGES_NESTED";

fn main() {
    println!("cargo::rerun-if-env-changed={NESTED}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets it"));
    let mut code = String::new();
    if env::var_os(NESTED).is_none() {
        let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
        let released = release_builds(&manifest.join("builds"));
        let here = host_target()
            .filter(|target| !released.iter().any(|(name, _)| name == target))
            .and_then(|target| build_here(&manifest, &out).map(|path| (target.to_owned(), path)));
        builds_code(&mut code, "BUILDS", "The release's builds", &released);
        builds_code(
            &mut code,
            "BUILT_HERE",
            "The build for this machine, made with this crate",
            here.as_slice(),
        );
    } else {
        builds_code(&mut code, "BUILDS", "None in the nested build", &[]);
        builds_code(&mut code, "BUILT_HERE", "None in the nested build", &[]);
    }
    fs::write(out.join("builds.rs"), code).expect("writing the generated code");
}

/// The release's builds in `dir`.
fn release_builds(dir: &Path) -> Vec<(String, PathBuf)> {
    println!("cargo::rerun-if-changed={}", dir.display());
    TARGETS
        .iter()
        .map(|target| ((*target).to_owned(), dir.join(target)))
        .filter(|(_, path)| path.is_file())
        .collect()
}

/// The remote platform this machine is, as the install names it, if corridor installs on such remotes. A Linux build
/// for the GNU C library serves remotes like this machine; the release's musl builds serve every Linux.
fn host_target() -> Option<&'static str> {
    let host = env::var("HOST").expect("cargo sets it");
    let arch = host.split('-').next()?;
    let os_is = |os: &str| host.contains(os);
    match arch {
        "x86_64" if os_is("-linux-") => Some("x86_64-unknown-linux-musl"),
        "aarch64" if os_is("-linux-") => Some("aarch64-unknown-linux-musl"),
        "x86_64" if os_is("-apple-darwin") => Some("x86_64-apple-darwin"),
        "aarch64" if os_is("-apple-darwin") => Some("aarch64-apple-darwin"),
        _ => None,
    }
}

/// Builds the workspace's `corridor-bridge` for this machine, in this build's profile, and gives its path; `None`
/// outside corridor's repository (this crate from crates.io), or when the build fails (a warning says why).
fn build_here(manifest: &Path, out: &Path) -> Option<PathBuf> {
    let workspace = manifest.parent()?;
    let bridge = workspace.join("bridge");
    if !bridge.join("Cargo.toml").is_file() {
        return None;
    }
    for watched in [workspace.join("src"), bridge.join("src")] {
        println!("cargo::rerun-if-changed={}", watched.display());
    }
    let release = env::var("PROFILE").is_ok_and(|profile| profile == "release");
    let target_dir = out.join("bridge-target");
    let mut cargo = Command::new(env::var_os("CARGO").expect("cargo sets it"));
    cargo
        .args(["build", "--package", "corridor-bridge", "--manifest-path"])
        .arg(workspace.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env(NESTED, "1")
        // What the outer build set for its own build scripts and compiler is not the nested build's.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_TARGET_DIR");
    if release {
        cargo.arg("--release");
    }
    match cargo.status() {
        Ok(status) if status.success() => {}
        Ok(status) => {
            println!(
                "cargo::warning=building the bridge for this machine failed ({status}): none is embedded"
            );
            return None;
        }
        Err(error) => {
            println!("cargo::warning=running cargo to build the bridge for this machine: {error}");
            return None;
        }
    }
    let program = target_dir
        .join(if release { "release" } else { "debug" })
        .join("corridor-bridge");
    program.is_file().then_some(program)
}

/// Writes `name`, a static list of builds: each target's name, and its file.
fn builds_code(code: &mut String, name: &str, doc: &str, builds: &[(String, PathBuf)]) {
    writeln!(code, "/// {doc}: each target's name, and its file.").expect("writing to a string");
    writeln!(code, "pub static {name}: &[(&str, &[u8])] = &[").expect("writing to a string");
    for (target, path) in builds {
        let path = path.to_str().expect("the build's path is UTF-8");
        writeln!(code, "    ({target:?}, include_bytes!({path:?})),").expect("writing to a string");
    }
    code.push_str("];\n");
}
