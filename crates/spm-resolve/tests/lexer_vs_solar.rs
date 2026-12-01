//! spm finds import paths with its own small lexer (`spm_rewrite::find_imports`). This test runs it
//! and forge's own parser (foundry-compilers' `SolData`, built on `solar`) over a corpus of Solidity
//! files and fails on any difference: in the import paths found, in their order, or in a path
//! falling outside the import statement solar reports.
//!
//! Corpus: `tests/lexer-corpus/` (tricky cases, always run) plus every directory listed in
//! `SPM_LEXER_CORPUS` (`:`-separated), e.g. whole projects with their dependencies checked out.
//! Files solar itself can't parse are skipped (forge falls back to a regex for those) and counted.

use foundry_compilers::resolver::parse::SolData;
use std::path::{Path, PathBuf};

fn corpus() -> Vec<PathBuf> {
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lexer-corpus")];
    if let Some(extra) = std::env::var_os("SPM_LEXER_CORPUS") {
        dirs.extend(std::env::split_paths(&extra));
    }
    let mut files = Vec::new();
    for d in dirs {
        for e in walkdir::WalkDir::new(&d).into_iter().flatten() {
            if e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "sol") {
                files.push(e.into_path());
            }
        }
    }
    files.sort();
    files
}

#[test]
fn spm_import_scanner_matches_solar() {
    let (mut compared, mut imports, mut solar_failed, mut not_utf8) = (0usize, 0usize, 0usize, 0usize);
    let mut diffs = Vec::new();
    for path in corpus() {
        let Ok(src) = std::fs::read_to_string(&path) else {
            not_utf8 += 1;
            continue;
        };
        let data = SolData::parse(&src, &path);
        if data.parse_result.is_err() {
            solar_failed += 1;
            continue;
        }
        compared += 1;
        let theirs: Vec<(String, std::ops::Range<usize>)> =
            data.imports.iter().map(|i| (i.data.path().to_string_lossy().into_owned(), i.span.clone())).collect();
        let ours = match spm_rewrite::find_imports(&src) {
            Ok(o) => o,
            Err(e) => {
                diffs.push(format!("{}: spm rejects the file ({e:?}); solar finds {:?}", path.display(), theirs));
                continue;
            }
        };
        imports += ours.len();
        let ours_paths: Vec<&str> = ours.iter().map(|i| i.path.as_str()).collect();
        let theirs_paths: Vec<&str> = theirs.iter().map(|(p, _)| p.as_str()).collect();
        if ours_paths != theirs_paths {
            diffs.push(format!("{}:\n    spm:   {ours_paths:?}\n    solar: {theirs_paths:?}", path.display()));
            continue;
        }
        for (o, (_, span)) in ours.iter().zip(&theirs) {
            if o.start < span.start || o.end > span.end {
                diffs.push(format!("{}: \"{}\" at {}..{} is outside solar's import statement {span:?}", path.display(), o.path, o.start, o.end));
            }
        }
    }
    eprintln!(
        "lexer vs solar: {compared} files compared ({imports} imports), {solar_failed} skipped (solar can't parse), {not_utf8} not UTF-8, {} difference(s)",
        diffs.len()
    );
    assert!(compared > 0, "empty corpus");
    assert!(diffs.is_empty(), "spm's import scanner disagrees with solar:\n{}", diffs.join("\n"));
}
