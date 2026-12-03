//! Builds of corridor's bridge for the most common remotes, Linux on x86-64 and arm64 (static, with musl), which
//! corridor's client embeds and uploads to a remote that doesn't have its version's bridge. corridor's release builds
//! them and publishes this crate with them; a build from the repository has none.
//!
//! Not for use on its own: corridor checks each build against the SHA-256 sums compiled into it before it installs
//! one.

include!(concat!(env!("OUT_DIR"), "/builds.rs"));

/// The embedded build for the Rust target `target` (`x86_64-unknown-linux-musl`, say), if there is one.
#[must_use]
pub fn build(target: &str) -> Option<&'static [u8]> {
    BUILDS
        .iter()
        .find(|(name, _)| *name == target)
        .map(|(_, build)| *build)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_without_a_build_has_none() {
        assert_eq!(build("riscv64gc-unknown-linux-musl"), None);
        assert!(BUILDS.iter().all(|(_, build)| !build.is_empty()));
    }
}
