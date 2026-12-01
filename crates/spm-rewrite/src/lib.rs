//! Finding import paths in Solidity source and rewriting them to relative paths.
//!
//! The scanner is a small lexer that understands exactly what matters for imports: line and block
//! comments, string literals (plain, `unicode`, `hex`, both quote styles, escapes) and the `import`
//! keyword at statement level. The import path is the first string literal between `import` and
//! the terminating `;`, which covers all four Solidity import forms:
//!
//! ```solidity
//! import "a.sol";
//! import "a.sol" as A;
//! import * as A from "a.sol";
//! import {X, Y as Z} from "a.sol";
//! ```
//!
//! Rewriting replaces only the bytes between the quotes, so every other byte of a file is kept.

use std::path::{Component, Path, PathBuf};

/// One import path occurrence: `start..end` is the byte range between the quotes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPath {
    pub start: usize,
    pub end: usize,
    pub path: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanError {
    /// The path string contains an escape sequence; solc would decode it, spm does not.
    EscapedPath { offset: usize },
}

/// Every import path in `src`, in order of appearance.
pub fn find_imports(src: &str) -> Result<Vec<ImportPath>, ScanError> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // Set after the `import` keyword until the terminating `;`.
    let mut in_import = false;
    let mut took_path = false;
    while i < b.len() {
        let c = b[i];
        // Comments.
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        // String literals (any prefix like `unicode`/`hex` is lexed as an identifier first).
        if c == b'"' || c == b'\'' {
            let quote = c;
            let start = i + 1;
            let mut j = start;
            let mut escaped = false;
            while j < b.len() && b[j] != quote {
                if b[j] == b'\\' {
                    escaped = true;
                    j += 1;
                }
                if b[j] == b'\n' {
                    break; // unterminated; let solc complain
                }
                j += 1;
            }
            let end = j.min(b.len());
            if in_import && !took_path {
                if escaped {
                    return Err(ScanError::EscapedPath { offset: start });
                }
                out.push(ImportPath { start, end, path: src[start..end].to_string() });
                took_path = true;
            }
            i = end + 1;
            continue;
        }
        // Identifiers / keywords.
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            // `import` is a reserved word in Solidity, so outside comments and strings it always
            // starts an import directive.
            if &b[start..i] == b"import" && !in_import {
                in_import = true;
                took_path = false;
            }
            continue;
        }
        if c == b';' {
            in_import = false;
        }
        i += 1;
    }
    Ok(out)
}

/// Replace import paths: `replacements` maps byte ranges (from [`find_imports`]) to new paths.
/// Ranges must not overlap. Everything outside the ranges is copied unchanged.
pub fn apply(src: &str, mut replacements: Vec<(ImportPath, String)>) -> String {
    replacements.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(src.len() + 64);
    let mut last = 0;
    for (r, new) in replacements {
        out.push_str(&src[last..r.start]);
        out.push_str(&new);
        last = r.end;
    }
    out.push_str(&src[last..]);
    out
}

/// Lexically normalise a `/`-separated path (resolving `.` and `..`), without touching the disk.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The import string that reaches `to` from a file at `from` (both relative to the same root,
/// `/`-separated). Always starts with `./` or `../`, so solc treats it as relative.
pub fn relative_import(from_file: &str, to_file: &str) -> String {
    let from_dir: Vec<&str> = from_file.split('/').collect::<Vec<_>>();
    let from_dir = &from_dir[..from_dir.len() - 1];
    let to: Vec<&str> = to_file.split('/').collect();
    let common = from_dir.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let ups = from_dir.len() - common;
    let rest = to[common..].join("/");
    if ups == 0 { format!("./{rest}") } else { format!("{}{rest}", "../".repeat(ups)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(src: &str) -> Vec<String> {
        find_imports(src).unwrap().into_iter().map(|i| i.path).collect()
    }

    #[test]
    fn all_import_forms() {
        let src = r#"
            pragma solidity ^0.8.0;
            import "a.sol";
            import 'b.sol' as B;
            import * as C from "c.sol";
            import {X, Y as Z} from "d.sol";
            import {
                X2,
                Y2
            } from "@scope/e.sol";
            contract K { string s = "import \"nope.sol\";"; }
        "#;
        assert_eq!(paths(src), ["a.sol", "b.sol", "c.sol", "d.sol", "@scope/e.sol"]);
    }

    #[test]
    fn ignores_comments_and_strings() {
        let src = r#"
            // import "commented.sol";
            /* import "block.sol";
               import "block2.sol"; */
            string constant S = "import 'str.sol';";
            /// @dev see import "natspec.sol"
            import "real.sol"; // trailing "x.sol"
        "#;
        assert_eq!(paths(src), ["real.sol"]);
    }

    #[test]
    fn comment_ending_in_a_full_stop_before_an_import() {
        // forge-std's StdUtils.sol: the comment's trailing `.` once made the scanner skip the
        // next line's import as if it were a member access (found by the lexer-vs-solar test).
        let src = "import {A} from \"./A.sol\";\n// TODO Remove import.\nimport {B} from \"./B.sol\";\n";
        assert_eq!(paths(src), ["./A.sol", "./B.sol"]);
    }

    #[test]
    fn rewrite_only_touches_paths() {
        let src = "import {A} from \"a/A.sol\";\nimport \"./B.sol\";\n";
        let imps = find_imports(src).unwrap();
        let out = apply(src, vec![(imps[0].clone(), "../lib/x/A.sol".into())]);
        assert_eq!(out, "import {A} from \"../lib/x/A.sol\";\nimport \"./B.sol\";\n");
    }

    #[test]
    fn escaped_paths_are_rejected() {
        assert!(find_imports("import \"a\\x41.sol\";").is_err());
    }

    #[test]
    fn relative_paths() {
        assert_eq!(relative_import("src/A.sol", "src/B.sol"), "./B.sol");
        assert_eq!(relative_import("src/x/A.sol", "lib/github/o/r/abc/src/B.sol"), "../../lib/github/o/r/abc/src/B.sol");
        assert_eq!(relative_import("A.sol", "lib/B.sol"), "./lib/B.sol");
        assert_eq!(
            relative_import("lib/github/a/b/111/src/X.sol", "lib/github/c/d/222/src/Y.sol"),
            "../../../../c/d/222/src/Y.sol"
        );
        assert_eq!(normalize(Path::new("a/b/../c/./d.sol")), PathBuf::from("a/c/d.sol"));
    }
}
