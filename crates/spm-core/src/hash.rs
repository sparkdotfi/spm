use anyhow::Result;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Tree hash of every regular file under `dir`, as specified in DESIGN.md section 8:
/// paths sorted by byte order, each file encoded as `path NUL len NUL contents`, SHA-256 over the
/// concatenation. File modes and empty directories are ignored; `.git` is skipped.
pub fn tree_hash(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(dir).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_file() {
            let rel = entry.path().strip_prefix(dir)?;
            if rel.components().any(|c| c.as_os_str() == ".git") {
                continue;
            }
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    files.sort();
    let mut h = Sha256::new();
    for rel in files {
        let bytes = std::fs::read(dir.join(&rel))?;
        h.update(rel.as_bytes());
        h.update([0]);
        h.update(bytes.len().to_string().as_bytes());
        h.update([0]);
        h.update(&bytes);
    }
    Ok(format!("sha256-{}", hex::encode(h.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_and_order_independent() {
        let base = std::env::temp_dir().join(format!("spm-hash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("a/b")).unwrap();
        std::fs::create_dir_all(base.join("empty")).unwrap();
        std::fs::write(base.join("z.sol"), "z").unwrap();
        std::fs::write(base.join("a/b/c.sol"), "c").unwrap();
        let h1 = tree_hash(&base).unwrap();
        std::fs::remove_dir_all(base.join("empty")).unwrap();
        assert_eq!(h1, tree_hash(&base).unwrap(), "empty dirs must not matter");
        std::fs::write(base.join("z.sol"), "Z").unwrap();
        assert_ne!(h1, tree_hash(&base).unwrap());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
