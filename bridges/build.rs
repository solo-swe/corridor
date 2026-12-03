//! Embeds the builds of corridor's bridge found in `builds/`, one file per target, named for it. corridor's release
//! puts them there before publishing; a build from the repository has none, and embeds nothing.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

/// The targets whose builds are embedded.
const TARGETS: [&str; 2] = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"];

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let builds = manifest.join("builds");
    println!("cargo::rerun-if-changed=builds");
    let mut code = String::from(
        "/// The embedded builds: each target's name, and its file.\n\
         pub static BUILDS: &[(&str, &[u8])] = &[\n",
    );
    for target in TARGETS {
        let path = builds.join(target);
        if path.is_file() {
            let path = path.to_str().expect("the build's path is UTF-8");
            writeln!(code, "    ({target:?}, include_bytes!({path:?})),")
                .expect("writing to a string");
        }
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets it"));
    fs::write(out.join("builds.rs"), code).expect("writing the generated code");
}
