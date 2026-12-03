//! Builds of corridor's bridge that corridor's client embeds and uploads to a remote that doesn't have its version's
//! bridge:
//!
//! - [`BUILDS`]: the release's, for the most common remotes, Linux on x86-64 and arm64 (static, with musl), which
//!   corridor's release builds and publishes this crate with;
//! - [`BUILT_HERE`]: in a build from corridor's repository, the workspace's bridge built for the machine doing the
//!   build, so a developer's client can install it there and on remotes like it.
//!
//! Not for use on its own: corridor checks each build against the sums it carries before it installs one.

include!(concat!(env!("OUT_DIR"), "/builds.rs"));

/// The embedded build for the Rust target `target` (`x86_64-unknown-linux-musl`, say), if there is one: the release's
/// first.
#[must_use]
pub fn build(target: &str) -> Option<&'static [u8]> {
    BUILDS
        .iter()
        .chain(BUILT_HERE)
        .find(|(name, _)| *name == target)
        .map(|(_, build)| *build)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_without_a_build_has_none() {
        assert_eq!(build("riscv64gc-unknown-linux-musl"), None);
        assert!(
            BUILDS
                .iter()
                .chain(BUILT_HERE)
                .all(|(_, build)| !build.is_empty())
        );
    }

    #[test]
    fn a_build_from_the_repository_embeds_one_for_this_machine() {
        if cfg!(any(target_os = "linux", target_os = "macos"))
            && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        {
            assert_eq!(
                BUILT_HERE.len(),
                1,
                "{:?}",
                BUILT_HERE.iter().map(|(name, _)| name).collect::<Vec<_>>()
            );
        }
    }
}
