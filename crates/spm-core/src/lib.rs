//! Core types shared by every spm crate: package identities, the tree hash, and the
//! `spm.toml` / `spm.lock` formats. Nothing here touches the network.

pub mod hash;
pub mod id;
pub mod lock;
pub mod manifest;

pub use hash::tree_hash;
pub use id::{Claims, PackageId, Target};
pub use lock::{LockedPackage, Lockfile, Phantom, Unreleased, UnreleasedReason, Unresolved, UnresolvedReason};
pub use manifest::{DepSpec, Manifest};

/// Major version of spm. Part of the lockfile: changing the rewrite algorithm is a major bump.
pub const SPM_MAJOR: u32 = 0;
/// The forge release whose import resolution spm embeds.
pub const FORGE_RESOLVER: &str = "1.10.1";
/// Folder (relative to the project root) that spm manages.
pub const LIB_DIR: &str = "lib";
/// Length of the commit prefix used in GitHub package folder names.
pub const SHORT_SHA: usize = 12;

/// True for files spm never rewrites and never fetches dependencies for: tests, scripts,
/// formal-verification harnesses and examples. `mocks/` is deliberately not excluded.
pub fn is_excluded(path_in_package: &str) -> bool {
    const DIRS: [&str; 7] = ["test", "tests", "script", "scripts", "certora", "examples", "node_modules"];
    if path_in_package.ends_with(".t.sol") || path_in_package.ends_with(".s.sol") {
        return true;
    }
    path_in_package.split('/').any(|seg| DIRS.contains(&seg))
}

#[cfg(test)]
mod tests {
    use super::is_excluded;

    #[test]
    fn exclusions() {
        assert!(is_excluded("test/Foo.sol"));
        assert!(is_excluded("src/test/Foo.sol"));
        assert!(is_excluded("certora/harness/X.sol"));
        assert!(is_excluded("src/Foo.t.sol"));
        assert!(is_excluded("script/Deploy.s.sol"));
        assert!(!is_excluded("contracts/mocks/token/ERC20Mock.sol"));
        assert!(!is_excluded("src/testing/Domain.sol"));
        assert!(!is_excluded("deploy/PSM3Deploy.sol"));
    }
}
