//! End-to-end scenarios, offline (see `common` for the harness). One test per row of the Phase 1
//! table in the hardening plan.

mod common;

use common::{Repo, World, sol};

// ---------- shared fixtures ----------

/// `acme/base`: two plain files, tagged v1. Returns its commit.
fn base(w: &World) -> String {
    let r = w.repo("acme", "base");
    r.write("src/Base.sol", &sol("contract Base {}"));
    r.write("src/Other.sol", &sol("contract Other {}"));
    let sha = r.commit("base");
    r.tag("v1");
    sha
}

/// `acme/lib`: a Foundry package with a submodule `lib/base` and every kind of import forge
/// resolves: a remapping, a context remapping, an absolute `src/...` import, and a relative import
/// into its own `lib/`. Tagged v1. Returns (base commit, lib commit).
fn lib(w: &World) -> (String, String) {
    let b = base(w);
    let r = w.repo("acme", "lib");
    r.write(
        "foundry.toml",
        "[profile.default]\nsrc = \"src\"\nlibs = [\"lib\"]\nremappings = [\"base/=lib/base/src/\", \"src/sub/:ctx/=lib/base/src/\"]\n",
    );
    r.write(
        "src/Lib.sol",
        &sol("import { Base } from \"base/Base.sol\";\nimport { Helper } from \"src/Helper.sol\";\nimport { Other } from \"../lib/base/src/Other.sol\";\n\ncontract Lib is Base, Helper {}"),
    );
    r.write("src/Helper.sol", &sol("contract Helper {}"));
    r.write("src/sub/Ctx.sol", &sol("import { Base } from \"ctx/Base.sol\";\n\ncontract Ctx is Base {}"));
    r.write("test/Lib.t.sol", &sol("import \"forge-std/Test.sol\";"));
    r.submodule("lib/base", "acme", "base", &b);
    let l = r.commit("lib");
    r.tag("v1");
    (b, l)
}

fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

// ---------- add ----------

#[test]
fn add_github_at_tag_commit_and_default_branch_tip() {
    let w = World::new();
    let r = w.repo("acme", "simple");
    r.write("src/S.sol", &sol("contract S {}"));
    let c1 = r.commit("one");
    r.tag("v1");
    r.write("src/T.sol", &sol("contract T {}"));
    let c2 = r.commit("two");

    let p = w.project("tag");
    p.spm(&["add", "acme/simple", "--tag", "v1"]).ok();
    assert!(p.read("spm.lock").contains(&format!("github/acme/simple@{c1}")));
    assert!(p.dir.join(Repo::lib_dir("acme", "simple", &c1)).join("src/S.sol").is_file());

    let p = w.project("commit");
    p.spm(&["add", "acme/simple", "--commit", &c1]).ok();
    assert!(p.read("spm.lock").contains(&format!("github/acme/simple@{c1}")));

    let p = w.project("tip");
    p.spm(&["add", "acme/simple"]).ok();
    assert!(p.read("spm.lock").contains(&format!("github/acme/simple@{c2}")));
    assert!(p.dir.join(Repo::lib_dir("acme", "simple", &c2)).join("src/T.sol").is_file());
}

/// A new project needs no init step: `add` lists spm's generated paths in .gitignore and turns
/// off remapping auto-detection, so the project passes `spm check` straight away. Running it again
/// changes nothing.
#[test]
fn add_sets_up_a_new_project() {
    let w = World::new();
    let r = w.repo("acme", "simple");
    r.write("src/S.sol", &sol("contract S {}"));
    r.commit("one");
    let p = w.project("p");
    p.write("foundry.toml", "[profile.default]\nsrc = \"src\"\n");
    p.write(".gitignore", "out/\ncache/");
    let out = p.spm(&["add", "acme/simple"]).ok();
    assert!(out.contains("added to .gitignore: lib/github/, lib/npm/, lib/.spm-state.json"), "{out}");
    assert!(out.contains("foundry.toml: set `auto_detect_remappings = false`"), "{out}");
    assert_eq!(p.read(".gitignore"), "out/\ncache/\n\n# spm: generated from spm.lock by `spm install`\nlib/github/\nlib/npm/\nlib/.spm-state.json\n");
    assert!(p.read("foundry.toml").contains("auto_detect_remappings = false"));
    assert!(p.spm(&["check"]).ok().contains("ok"));
    let (gi, ft) = (p.read(".gitignore"), p.read("foundry.toml"));
    let out = p.spm(&["install"]).ok();
    assert!(!out.contains(".gitignore") && !out.contains("foundry.toml"), "{out}");
    assert_eq!((gi, ft), (p.read(".gitignore"), p.read("foundry.toml")));
}

/// A project still on submodules or remappings gets its .gitignore entries, but foundry.toml is
/// left alone (turning auto-detection off would break those imports), with a pointer to migrate.
#[test]
fn add_leaves_foundry_toml_alone_while_remappings_are_in_use() {
    let w = World::new();
    let r = w.repo("acme", "simple");
    r.write("src/S.sol", &sol("contract S {}"));
    r.commit("one");
    let p = w.project("p");
    p.write("foundry.toml", "[profile.default]\nremappings = [\"x/=lib/x/\"]\n");
    let out = p.spm(&["add", "acme/simple"]).ok();
    assert!(out.contains("note: the project still uses remappings in foundry.toml [profile.default]"), "{out}");
    assert!(out.contains("spm migrate"), "{out}");
    assert_eq!(p.read("foundry.toml"), "[profile.default]\nremappings = [\"x/=lib/x/\"]\n");
    assert!(p.read(".gitignore").contains("lib/github/\n"));
}

#[test]
fn add_npm_with_range_locks_highest_match_and_integrity() {
    let w = World::new();
    for v in ["1.0.0", "1.2.0", "2.0.0"] {
        w.publish_npm("@oz/c", v, &[("C.sol", &sol("contract C {}"))], &[]);
    }
    let p = w.project("npm");
    p.spm(&["add", "npm:@oz/c", "--version", "^1.0.0"]).ok();
    let lock = p.read("spm.lock");
    assert!(lock.contains("npm/@oz/c@1.2.0"), "{lock}");
    assert!(lock.contains("integrity = \"sha512-"), "{lock}");
    assert!(p.dir.join("lib/npm/@oz/c/1.2.0/C.sol").is_file());
}

// ---------- resolution ----------

#[test]
fn forge_resolution_kinds_become_relative_imports() {
    let w = World::new();
    let (b, l) = lib(&w);
    let p = w.project("p");
    p.spm(&["add", "acme/lib", "--tag", "v1"]).ok();
    let lib_dir = Repo::lib_dir("acme", "lib", &l);
    let base12 = &b[..12];

    let main = p.read(&format!("{lib_dir}/src/Lib.sol"));
    assert!(main.contains(&quoted(&format!("../../../base/{base12}/src/Base.sol"))), "remapping:\n{main}");
    assert!(main.contains(&quoted("./Helper.sol")), "absolute src/ import:\n{main}");
    assert!(main.contains(&quoted(&format!("../../../base/{base12}/src/Other.sol"))), "relative into own lib/:\n{main}");
    let ctx = p.read(&format!("{lib_dir}/src/sub/Ctx.sol"));
    assert!(ctx.contains(&quoted(&format!("../../../../base/{base12}/src/Base.sol"))), "context remapping:\n{ctx}");
    // Test files of a direct dependency are not rewritten.
    assert!(p.read(&format!("{lib_dir}/test/Lib.t.sol")).contains("\"forge-std/Test.sol\""));
}

#[test]
fn npm_workspace_declared_and_phantom_dependencies() {
    let w = World::new();
    w.publish_npm("bytes", "1.0.0", &[("Bytes.sol", &sol("library Bytes {}"))], &[]);
    w.publish_npm("bytes", "1.3.0", &[("Bytes.sol", &sol("library Bytes {}"))], &[]);
    w.publish_npm("bytes", "2.0.0", &[("Bytes.sol", &sol("library Bytes {}"))], &[]);
    w.publish_npm("@oz/c", "1.2.0", &[("C.sol", &sol("contract C {}"))], &[("bytes", "^1.0.0")]);
    w.publish_npm("@oz/c", "2.0.0", &[("C.sol", &sol("contract C {}"))], &[]);

    let r = w.repo("acme", "mono");
    r.write("package.json", r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#);
    r.write("packages/a/package.json", r#"{"name":"@acme/a"}"#);
    r.write("packages/a/contracts/A.sol", &sol("contract A {}"));
    r.write("packages/b/package.json", r#"{"name":"@acme/b","devDependencies":{"@oz/c":"^1.0.0"}}"#);
    r.write(
        "packages/b/contracts/B.sol",
        &sol("import \"@acme/a/contracts/A.sol\";\nimport \"@oz/c/C.sol\";\nimport \"bytes/Bytes.sol\";\n\ncontract B {}"),
    );
    let m = r.commit("mono");

    let p = w.project("p");
    p.spm(&["add", "acme/mono"]).ok();
    let lock = p.read("spm.lock");
    assert!(lock.contains("npm/@oz/c@1.2.0"), "{lock}");
    assert!(lock.contains("npm/bytes@1.3.0"), "{lock}");
    assert!(lock.contains("phantom") && lock.contains("bytes"), "phantom dependency recorded:\n{lock}");
    let b = p.read(&format!("{}/packages/b/contracts/B.sol", Repo::lib_dir("acme", "mono", &m)));
    assert!(b.contains(&quoted("../../a/contracts/A.sol")), "workspace sibling:\n{b}");
    assert!(b.contains(&quoted("../../../../../../../npm/@oz/c/1.2.0/C.sol")), "declared dependency:\n{b}");
    assert!(b.contains(&quoted("../../../../../../../npm/bytes/1.3.0/Bytes.sol")), "phantom dependency:\n{b}");
}

#[test]
fn only_files_reachable_from_direct_dependencies_are_resolved() {
    let w = World::new();
    let d = w.repo("acme", "dep");
    d.write("src/Used.sol", &sol("contract Used {}"));
    d.write("src/Unused.sol", &sol("import \"missing/Nope.sol\";\n\ncontract Unused {}"));
    let dep = d.commit("dep");
    let a = w.repo("acme", "app");
    a.write("foundry.toml", "[profile.default]\nremappings = [\"dep/=lib/dep/src/\"]\n");
    a.write("src/App.sol", &sol("import \"dep/Used.sol\";\n\ncontract App {}"));
    a.submodule("lib/dep", "acme", "dep", &dep);
    a.commit("app");

    let p = w.project("p");
    p.spm(&["add", "acme/app"]).ok();
    let lock = p.read("spm.lock");
    assert!(!lock.contains("missing/Nope.sol"), "unreached file must not be resolved:\n{lock}");
    let unused = p.read(&format!("{}/src/Unused.sol", Repo::lib_dir("acme", "dep", &dep)));
    assert!(unused.contains("\"missing/Nope.sol\""), "unreached file stays pristine:\n{unused}");
}

// ---------- identity ----------

#[test]
fn same_commit_under_two_names_is_one_package() {
    let w = World::new();
    let l = w.repo("acme", "lib2");
    l.write("src/L.sol", &sol("contract L {}"));
    let c = l.commit("lib2");
    w.mirror(&l, "renamed", "lib2");
    let u = w.repo("acme", "user");
    u.write("foundry.toml", "[profile.default]\nremappings = [\"x/=lib/x/src/\"]\n");
    u.write("src/U.sol", &sol("import \"x/L.sol\";\n\ncontract U {}"));
    u.submodule("lib/x", "renamed", "lib2", &c);
    u.commit("user");

    let p = w.project("p");
    p.spm(&["add", "acme/lib2", "--commit", &c]).ok();
    p.spm(&["add", "acme/user"]).ok();
    let lock = p.read("spm.lock");
    assert!(lock.contains(&format!("github/acme/lib2@{c}")), "{lock}");
    assert!(!lock.contains("github/renamed/lib2@"), "the second name must merge into the first:\n{lock}");
    assert!(!p.dir.join("lib/github/renamed").exists());
}

// ---------- the commit rule ----------

#[test]
fn direct_dependency_on_a_non_default_branch_is_rejected() {
    let w = World::new();
    let r = w.repo("acme", "br");
    r.write("src/A.sol", &sol("contract A {}"));
    r.commit("main");
    r.git(&["checkout", "-q", "-b", "feature"]);
    r.write("src/B.sol", &sol("contract B {}"));
    let f = r.commit("feature");
    r.git(&["checkout", "-q", "main"]);

    let p = w.project("p");
    let out = p.spm(&["add", "acme/br", "--commit", &f]).err();
    assert!(out.contains("only on branch `feature`") && out.contains("--allow-unreleased"), "{out}");
    assert!(!p.dir.join("spm.lock").exists());
}

/// `--allow-unreleased` accepts such a commit: saved in spm.toml, recorded in spm.lock as
/// unreleased, and warned about by `add` and `check`. Taking it out of spm.toml rejects it again.
#[test]
fn allow_unreleased_accepts_a_direct_dependency_off_the_default_branch() {
    let w = World::new();
    let r = w.repo("acme", "br");
    r.write("src/A.sol", &sol("contract A {}"));
    r.commit("main");
    r.git(&["checkout", "-q", "-b", "feature"]);
    r.write("src/B.sol", &sol("contract B {}"));
    let f = r.commit("feature");
    r.git(&["checkout", "-q", "main"]);

    let p = w.project("p");
    assert!(p.spm(&["add", "acme/br", "--allow-unreleased"]).err().contains("--commit"));
    let out = p.spm(&["add", "acme/br", "--commit", &f, "--allow-unreleased"]).ok();
    assert!(out.contains("only on branch `feature`") && out.contains("allowed by `allow_unreleased` in spm.toml"), "{out}");
    assert!(p.read("spm.toml").contains("allow_unreleased = true"), "{}", p.read("spm.toml"));
    let lock = p.read("spm.lock");
    assert!(lock.contains("reason = \"other-branch\"\nbranch = \"feature\""), "{lock}");
    assert!(p.dir.join(Repo::lib_dir("acme", "br", &f)).join("src/B.sol").is_file());
    let check = p.spm(&["check"]).ok();
    assert!(check.contains("unreleased commit, only on branch `feature` (direct dependency `br`, allowed in spm.toml"), "{check}");

    p.write("spm.toml", &p.read("spm.toml").replace("allow_unreleased = true\n", ""));
    let out = p.spm(&["update"]).err();
    assert!(out.contains("not on the default branch or a tag") && out.contains("--allow-unreleased"), "{out}");
}

#[test]
fn transitive_dependency_on_a_deleted_branch_is_accepted_and_recorded() {
    let w = World::new();
    let g = w.repo("acme", "ghost");
    g.write("src/G.sol", &sol("contract G0 {}"));
    g.commit("main");
    g.git(&["checkout", "-q", "-b", "gone"]);
    g.write("src/G.sol", &sol("contract G {}"));
    let gone = g.commit("on a branch that will be deleted");
    g.git(&["checkout", "-q", "main"]);
    g.git(&["branch", "-q", "-D", "gone"]);

    let t = w.repo("acme", "top");
    t.write("foundry.toml", "[profile.default]\nremappings = [\"ghost/=lib/ghost/src/\"]\n");
    t.write("src/T.sol", &sol("import \"ghost/G.sol\";\n\ncontract T {}"));
    t.submodule("lib/ghost", "acme", "ghost", &gone);
    t.commit("top");

    let p = w.project("p");
    p.write("foundry.toml", "[profile.default]\nauto_detect_remappings = false\nsolc = \"0.8.30\"\nevm_version = \"cancun\"\n");
    let out = p.spm(&["add", "acme/top"]).ok();
    assert!(out.contains("not on any branch or tag"), "{out}");
    let lock = p.read("spm.lock");
    assert!(lock.contains("unreleased"), "{lock}");
    let check = p.spm(&["check"]).ok();
    assert!(check.contains("unreleased commit"), "{check}");
}

// ---------- install ----------

#[test]
fn install_from_an_empty_store_reproduces_lib_byte_for_byte() {
    let w = World::new();
    lib(&w);
    let p = w.project("p");
    p.spm(&["add", "acme/lib", "--tag", "v1"]).ok();
    let before = p.lib_snapshot();
    assert!(!before.is_empty());
    std::fs::remove_dir_all(p.dir.join("lib")).unwrap();
    p.spm_with(&["install"], "fresh").ok();
    assert_eq!(before, p.lib_snapshot());
}

// ---------- update / remove ----------

#[test]
fn update_retargets_project_imports_and_reports_missing_files() {
    let w = World::new();
    let r = w.repo("acme", "fs");
    r.write("src/T.sol", &sol("contract T {}"));
    r.write("src/Gone.sol", &sol("contract Gone {}"));
    let v1 = r.commit("v1");
    r.tag("v1");
    std::fs::remove_file(r.dir.join("src/Gone.sol")).unwrap();
    r.write("src/T.sol", &sol("contract T { uint x; }"));
    let v2 = r.commit("v2");
    r.tag("v2");

    let p = w.project("p");
    p.spm(&["add", "acme/fs", "--tag", "v1"]).ok();
    let old = Repo::lib_dir("acme", "fs", &v1);
    p.write("src/X.sol", &sol(&format!("import \"../{old}/src/T.sol\";\nimport \"../{old}/src/Gone.sol\";\n\ncontract X {{}}")));
    let manifest = p.read("spm.toml").replace("tag = \"v1\"", "tag = \"v2\"");
    p.write("spm.toml", &manifest);
    let out = p.spm(&["update"]).ok();
    let x = p.read("src/X.sol");
    let new = Repo::lib_dir("acme", "fs", &v2);
    assert!(x.contains(&quoted(&format!("../{new}/src/T.sol"))), "{x}");
    assert!(x.contains(&quoted(&format!("../{old}/src/Gone.sol"))), "missing file left alone:\n{x}");
    assert!(out.contains("does not exist"), "{out}");
}

#[test]
fn remove_reports_imports_into_the_removed_dependency() {
    let w = World::new();
    let r = w.repo("acme", "fs");
    r.write("src/T.sol", &sol("contract T {}"));
    let v1 = r.commit("v1");
    let p = w.project("p");
    p.spm(&["add", "acme/fs"]).ok();
    p.write("src/X.sol", &sol(&format!("import \"../{}/src/T.sol\";\n\ncontract X {{}}", Repo::lib_dir("acme", "fs", &v1))));
    let out = p.spm(&["remove", "fs"]).ok();
    assert!(out.contains("points into removed dependency"), "{out}");
    assert!(!p.dir.join(Repo::lib_dir("acme", "fs", &v1)).exists());
}

// ---------- migrate ----------

/// A submodule-based project using `acme/lib` through a remapping, with a `remappings.txt` and
/// a comment in `foundry.toml` (which a migration must keep).
fn submodule_project<'a>(w: &'a World, name: &str, l: &str) -> Repo<'a> {
    let p = w.project(name);
    p.write(
        "foundry.toml",
        "# project settings\n[profile.default]\nsrc = \"src\"\nlibs = [\"lib\"]\nsolc = \"0.8.30\"\nevm_version = \"cancun\"\nremappings = [\"lib-x/=lib/lib/src/\"]\n\n[profile.ci]\ninclude_paths = [\"lib\"]\n",
    );
    p.write("remappings.txt", "lib-x/=lib/lib/src/\n");
    p.write(".gitignore", "out/\ncache/\n");
    p.write("src/P.sol", &sol("import { Lib } from \"lib-x/Lib.sol\";\n\ncontract P is Lib {}"));
    p.submodule("lib/lib", "acme", "lib", l);
    p.commit("project");
    p
}

/// By default `spm migrate` finishes the job: imports rewritten, submodules removed, foundry.toml
/// and remappings.txt cleaned up, .gitignore updated, and the project passes `spm check`.
#[test]
fn migrate_completes_the_migration() {
    let w = World::new();
    let (_, l) = lib(&w);
    let p = submodule_project(&w, "p", &l);
    let out = p.spm(&["migrate"]).ok();
    assert!(out.contains("using 2 local submodule checkout(s), 2 clean enough to resolve in place"), "{out}");
    assert!(out.contains("spm check: ok"), "{out}");
    assert!(p.read("spm.toml").contains(&format!("commit = \"{l}\"")));
    assert!(p.read("spm.lock").contains(&format!("github/acme/lib@{l}")));
    let src = p.read("src/P.sol");
    assert!(src.contains(&quoted(&format!("../{}/src/Lib.sol", Repo::lib_dir("acme", "lib", &l)))), "{src}");
    // Submodules gone: working tree, index, .gitmodules and git directory.
    assert!(!p.dir.join("lib/lib").exists());
    assert!(!p.dir.join(".gitmodules").exists());
    assert!(!p.dir.join(".git/modules/lib/lib").exists());
    assert!(!p.git(&["ls-files", "-s"]).contains("160000"));
    // foundry.toml: remappings and include_paths gone, auto-detection off, the rest kept.
    let ft = p.read("foundry.toml");
    assert!(!ft.contains("remappings = [") && !ft.contains("include_paths"), "{ft}");
    assert!(ft.contains("auto_detect_remappings = false"), "{ft}");
    assert!(ft.contains("# project settings") && ft.contains("evm_version = \"cancun\""), "{ft}");
    assert!(!p.dir.join("remappings.txt").exists());
    let gi = p.read(".gitignore");
    assert!(gi.starts_with("out/\ncache/\n") && gi.contains("lib/github/\nlib/npm/\nlib/.spm-state.json\n"), "{gi}");
    // Nothing is committed: the migration is left for review.
    assert!(!p.git(&["status", "--porcelain"]).is_empty());
}

/// A submodule pinned to a commit on a feature branch migrates with `allow_unreleased = true` and a
/// warning naming it; the other submodule keeps the normal rule. The lockfile is exactly what
/// re-locking the saved spm.toml gives.
#[test]
fn migrate_allows_unreleased_submodule_pins_and_warns_about_each() {
    let w = World::new();
    let (_, l) = lib(&w);
    let f = w.repo("acme", "feat");
    f.write("src/F.sol", &sol("contract F0 {}"));
    f.commit("main");
    f.git(&["checkout", "-q", "-b", "feature"]);
    f.write("src/F.sol", &sol("contract F {}"));
    let fc = f.commit("unmerged work");
    f.git(&["checkout", "-q", "main"]);

    let p = w.project("p");
    p.write("foundry.toml", "[profile.default]\nsrc = \"src\"\nremappings = [\"lib-x/=lib/lib/src/\", \"feat/=lib/feat/src/\"]\n");
    p.write("src/P.sol", &sol("import { Lib } from \"lib-x/Lib.sol\";\nimport { F } from \"feat/F.sol\";\n\ncontract P is Lib, F {}"));
    p.submodule("lib/lib", "acme", "lib", &l);
    p.submodule("lib/feat", "acme", "feat", &fc);
    p.commit("project");

    let out = p.spm(&["migrate"]).ok();
    assert!(
        out.contains(&format!("warning: `feat` (github/acme/feat@{fc}) is pinned to a commit only on branch `feature`, not on the default branch or a tag; migrated with `allow_unreleased = true` in spm.toml")),
        "{out}"
    );
    assert!(!out.contains("`lib` (github/acme/lib"), "{out}");
    assert!(!out.contains("spm add"), "{out}");
    let manifest = p.read("spm.toml");
    assert_eq!(manifest.matches("allow_unreleased = true").count(), 1, "{manifest}");
    let feat = &manifest[manifest.find("[dependencies.feat]").expect("feat in spm.toml")..];
    assert!(feat.lines().take(4).any(|l| l == "allow_unreleased = true"), "{manifest}");
    let lock = p.read("spm.lock");
    assert!(lock.contains("reason = \"other-branch\"\nbranch = \"feature\""), "{lock}");
    assert!(p.spm(&["check"]).ok().contains("direct dependency `feat`, allowed in spm.toml"));
    // Re-locking the saved spm.toml changes nothing.
    p.spm(&["update"]).ok();
    assert_eq!(p.read("spm.lock"), lock);
}

/// The full migration edits the project, so it refuses to run over uncommitted changes.
#[test]
fn migrate_requires_committed_changes() {
    let w = World::new();
    let (_, l) = lib(&w);
    let p = submodule_project(&w, "p", &l);
    p.write("src/P.sol", &sol("import { Lib } from \"lib-x/Lib.sol\";\n\ncontract P is Lib { uint x; }"));
    let out = p.spm(&["migrate"]).err();
    assert!(out.contains("uncommitted changes") && out.contains("src/P.sol"), "{out}");
    assert!(!p.dir.join("spm.lock").exists());
}

/// `--keep-existing` writes spm.toml, spm.lock, lib/ and the report, and nothing else.
#[test]
fn migrate_keep_existing_leaves_the_project_untouched() {
    let w = World::new();
    let (_, l) = lib(&w);
    let p = submodule_project(&w, "p", &l);
    let before = (p.read("src/P.sol"), p.read("foundry.toml"), p.read(".gitmodules"), p.read(".gitignore"), p.read("remappings.txt"));
    let out = p.spm(&["migrate", "--keep-existing"]).ok();
    assert!(out.contains("kept the project as it is"), "{out}");
    assert_eq!(before, (p.read("src/P.sol"), p.read("foundry.toml"), p.read(".gitmodules"), p.read(".gitignore"), p.read("remappings.txt")));
    assert!(p.dir.join("lib/lib/src/Lib.sol").exists());
    assert!(p.dir.join("spm.lock").exists() && p.dir.join("spm-migrate.json").exists());
}

#[test]
fn migrate_with_a_dirty_submodule_falls_back_to_the_store_with_the_same_lockfile() {
    let w = World::new();
    let (_, l) = lib(&w);
    let clean = submodule_project(&w, "clean", &l);
    clean.spm_with(&["migrate", "--keep-existing"], "a").ok();
    let dirty = submodule_project(&w, "dirty", &l);
    std::fs::write(dirty.dir.join("lib/lib/untracked.txt"), "x").unwrap();
    let out = dirty.spm_with(&["migrate", "--keep-existing"], "b").ok();
    assert!(out.contains("2 local submodule checkout(s), 1 clean enough"), "{out}");
    assert_eq!(clean.read("spm.lock"), dirty.read("spm.lock"));
}

// ---------- check ----------

#[test]
fn check_reports_every_rule_once() {
    let w = World::new();
    let (b, l) = lib(&w);
    let p = w.project("p");
    p.spm(&["add", "acme/lib", "--tag", "v1"]).ok();
    p.write(
        "foundry.toml",
        "[profile.default]\nremappings = [\"x/=lib/x/\"]\ninclude_paths = [\"lib\"]\nsolc = \"0.8.30\"\nevm_version = \"cancun\"\n",
    );
    p.write("remappings.txt", "x/=lib/x/\n");
    p.write(
        "src/A.sol",
        &sol(&format!(
            "import \"forge-std/Test.sol\";\nimport \"../{}/src/Base.sol\";\nimport \"../{}/src/Lib.sol\";\n\ncontract A {{}}",
            Repo::lib_dir("acme", "base", &b),
            Repo::lib_dir("acme", "lib", &l)
        )),
    );
    let lib_file = p.dir.join(Repo::lib_dir("acme", "lib", &l)).join("src/Helper.sol");
    std::fs::write(&lib_file, "tampered").unwrap();
    let out = p.spm(&["check", "--deep"]).err();
    let once = |needle: &str| assert_eq!(out.matches(needle).count(), 1, "`{needle}` once in:\n{out}");
    once("remappings.txt exists");
    once("sets `remappings`");
    once("sets `include_paths`");
    once("must set `auto_detect_remappings = false`");
    once("\"forge-std/Test.sol\" is not relative");
    once("not a direct dependency");
    once("differs from spm.lock");
}

// ---------- determinism ----------

#[test]
fn same_manifest_with_fresh_stores_gives_identical_lockfiles() {
    let w = World::new();
    lib(&w);
    let a = w.project("a");
    a.spm_with(&["add", "acme/lib", "--tag", "v1"], "one").ok();
    let b = w.project("b");
    b.write("spm.toml", &a.read("spm.toml"));
    b.spm_with(&["update"], "two").ok();
    assert_eq!(a.read("spm.lock"), b.read("spm.lock"));
}

// ---------- Phase 2 regression tests ----------

/// Bug 5: forge's config must see only the package's own files, never the user's environment or
/// global `~/.foundry/foundry.toml`, and spm must not modify its own environment to achieve that.
#[test]
fn forge_resolution_ignores_foundry_env_and_global_config() {
    let w = World::new();
    lib(&w);
    let clean = w.project("clean");
    clean.spm_with(&["add", "acme/lib", "--tag", "v1"], "a").ok();

    // Both would redirect `base/` away from `lib/base/src/` if forge saw them.
    let global = w.home().join(".foundry");
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(global.join("foundry.toml"), "[profile.default]\nremappings = [\"base/=lib/base/\"]\n").unwrap();
    let hostile = w.project("hostile");
    hostile
        .spm_env(
            &["add", "acme/lib", "--tag", "v1"],
            "b",
            &[("FOUNDRY_REMAPPINGS", "base/=lib/base/"), ("DAPP_REMAPPINGS", "base/=lib/base/"), ("FOUNDRY_PROFILE", "other")],
        )
        .ok();
    assert_eq!(clean.read("spm.lock"), hostile.read("spm.lock"));
}

/// Bug 1: `spm check` must scan the source folders `foundry.toml` sets, not only `src/`.
#[test]
fn check_scans_the_folders_foundry_toml_sets() {
    let w = World::new();
    let r = w.repo("acme", "fs");
    r.write("src/T.sol", &sol("contract T {}"));
    r.commit("fs");
    let p = w.project("p");
    p.spm(&["add", "acme/fs"]).ok();
    p.write(
        "foundry.toml",
        "[profile.default]\nsrc = \"contracts\"\ntest = \"tests\"\nauto_detect_remappings = false\nsolc = \"0.8.30\"\nevm_version = \"cancun\"\n",
    );
    p.write("contracts/C.sol", &sol("import \"fs/T.sol\";\n\ncontract C {}"));
    p.write("tests/C.t.sol", &sol("import \"forge-std/Test.sol\";"));
    let out = p.spm(&["check"]).err();
    assert!(out.contains("contracts/C.sol: import \"fs/T.sol\" is not relative"), "{out}");
    assert!(out.contains("tests/C.t.sol: import \"forge-std/Test.sol\" is not relative"), "{out}");
}

/// A package containing symlinks (a `.sol` file, a folder) is accepted with a warning. The links
/// are not installed and are listed in the lockfile; an import through one is recorded as
/// unresolved instead of silently pointing at a file `lib/` doesn't have.
#[test]
fn symlinks_in_packages_are_ignored_with_a_warning() {
    let w = World::new();
    let r = w.repo("acme", "linky");
    r.write("src/Real.sol", &sol("contract Real {}"));
    r.write("shared/Shared.sol", &sol("contract Shared {}"));
    std::os::unix::fs::symlink("Real.sol", r.dir.join("src/Alias.sol")).unwrap();
    std::fs::create_dir_all(r.dir.join("test")).unwrap();
    std::os::unix::fs::symlink("../shared", r.dir.join("test/shared")).unwrap();
    r.write("test/T.t.sol", &sol("import \"./shared/Shared.sol\";\nimport \"../src/Alias.sol\";"));
    r.write("src/Uses.sol", &sol("import \"./Alias.sol\";\nimport \"./Real.sol\";"));
    let c = r.commit("with symlinks");
    let p = w.project("p");
    let out = p.spm(&["add", "acme/linky"]).ok();
    assert!(out.contains("ignored 2 symlink(s), not installed (listed in spm.lock): src/Alias.sol, test/shared"), "{out}");
    assert!(out.contains("src/Uses.sol: \"./Alias.sol\" goes through a symlink"), "{out}");
    let lock = p.read("spm.lock");
    assert!(lock.contains("symlinks = [\n    \"src/Alias.sol\",\n    \"test/shared\",\n]"), "{lock}");
    assert!(lock.contains("import = \"./Alias.sol\"\nreason = \"symlink\""), "{lock}");
    // Tests aren't resolved, so their imports through symlinks don't count.
    assert!(!lock.contains("Shared.sol"), "{lock}");
    let dir = p.dir.join(Repo::lib_dir("acme", "linky", &c));
    assert!(dir.join("src/Real.sol").is_file() && dir.join("shared/Shared.sol").is_file());
    assert!(!dir.join("src/Alias.sol").exists() && !dir.join("test/shared").exists());
    // A fresh store gives the same lockfile.
    let p2 = w.project("p2");
    p2.spm_with(&["add", "acme/linky"], "fresh").ok();
    assert_eq!(p2.read("spm.lock"), lock);
}

/// Bug 4: the lockfile keeps each direct dependency's request field by field; only a changed
/// request (not how it is displayed) re-resolves it.
#[test]
fn direct_requests_are_stored_structurally_and_only_changes_re_resolve() {
    let w = World::new();
    let r = w.repo("acme", "fs");
    r.write("src/T.sol", &sol("contract T {}"));
    r.commit("v1");
    r.tag("v1");
    r.write("src/T.sol", &sol("contract T { uint x; }"));
    r.commit("v2");
    r.tag("v2");
    let o = w.repo("acme", "other");
    o.write("src/O.sol", &sol("contract O {}"));
    o.commit("other");

    let p = w.project("p");
    p.spm(&["add", "acme/fs", "--tag", "v1"]).ok();
    let lock = p.read("spm.lock");
    assert!(lock.contains("[direct.fs.requested]\ngithub = \"acme/fs\"\ntag = \"v1\""), "{lock}");

    // Unchanged request: reused, not resolved again.
    let out = p.spm(&["add", "acme/other"]).ok();
    assert!(!out.contains("resolving fs"), "{out}");

    // Changed request: resolved again.
    p.write("spm.toml", &p.read("spm.toml").replace("tag = \"v1\"", "tag = \"v2\""));
    let out = p.spm(&["remove", "other"]).ok();
    assert!(out.contains("resolving fs"), "{out}");
    assert!(p.read("spm.lock").contains("tag = \"v2\""));
}

/// Bug 3: the lockfile records facts (structured fields), never formatted messages, so rewording
/// spm's output can't change a lockfile. Golden file: regenerate on purpose with
/// `SPM_UPDATE_GOLDEN=1 cargo test`.
#[test]
fn lockfile_structured_entries_match_the_golden_file() {
    let w = World::new();
    // phantom + unresolved: an npm-workspace package with an undeclared dependency and a dead import
    w.publish_npm("bytes", "1.3.0", &[("Bytes.sol", &sol("library Bytes {}"))], &[]);
    w.publish_npm("@oz/c", "1.2.0", &[("C.sol", &sol("contract C {}"))], &[("bytes", "^1.0.0")]);
    let m = w.repo("acme", "mono");
    m.write("package.json", r#"{"name":"mono","private":true,"workspaces":["packages/*"]}"#);
    m.write("packages/b/package.json", r#"{"name":"@acme/b","devDependencies":{"@oz/c":"^1.0.0"}}"#);
    m.write("packages/b/contracts/B.sol", &sol("import \"@oz/c/C.sol\";\nimport \"bytes/Bytes.sol\";\n\ncontract B {}"));
    m.write("packages/b/contracts/Dead.sol", &sol("import \"nowhere/X.sol\";\n\ncontract Dead {}"));
    m.commit("mono");
    // unreleased: a dependency of a dependency on a deleted branch
    let g = w.repo("acme", "ghost");
    g.write("src/G.sol", &sol("contract G0 {}"));
    g.commit("main");
    g.git(&["checkout", "-q", "-b", "gone"]);
    g.write("src/G.sol", &sol("contract G {}"));
    let gone = g.commit("gone");
    g.git(&["checkout", "-q", "main"]);
    g.git(&["branch", "-q", "-D", "gone"]);
    let t = w.repo("acme", "top");
    t.write("foundry.toml", "[profile.default]\nremappings = [\"ghost/=lib/ghost/src/\"]\n");
    t.write("src/T.sol", &sol("import \"ghost/G.sol\";\n\ncontract T {}"));
    t.submodule("lib/ghost", "acme", "ghost", &gone);
    t.commit("top");

    let p = w.project("p");
    p.spm(&["add", "acme/mono"]).ok();
    p.spm(&["add", "acme/top"]).ok();
    let lock = p.read("spm.lock");
    for prose in ["deleted branch", "fork", "(via", "not on any branch", "warning"] {
        assert!(!lock.contains(prose), "lockfile contains message text `{prose}`:\n{lock}");
    }
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/structured.lock");
    if std::env::var_os("SPM_UPDATE_GOLDEN").is_some() {
        std::fs::write(&golden, &lock).unwrap();
    }
    let expected = std::fs::read_to_string(&golden).expect("golden file; generate it with SPM_UPDATE_GOLDEN=1");
    assert_eq!(lock, expected, "lockfile differs from tests/golden/structured.lock");
}

/// Bug 2, refined by real packages (LayerZero-v2 symlinks Move files between chains): a symlinked
/// non-Solidity file is not installed but is listed in the lockfile, never silently dropped.
#[test]
fn symlinked_non_solidity_files_are_listed_not_silently_dropped() {
    let w = World::new();
    let r = w.repo("acme", "movey");
    r.write("src/Real.sol", &sol("contract Real {}"));
    r.write("aptos/dvn.move", "module dvn {}");
    std::os::unix::fs::symlink("../aptos/dvn.move", r.dir.join("src/dvn.move")).ok();
    std::fs::create_dir_all(r.dir.join("initia")).unwrap();
    std::os::unix::fs::symlink("../aptos/dvn.move", r.dir.join("initia/dvn.move")).unwrap();
    let c = r.commit("with a non-Solidity symlink");
    let p = w.project("p");
    p.spm(&["add", "acme/movey"]).ok();
    let lock = p.read("spm.lock");
    assert!(lock.contains("symlinks = [\n    \"initia/dvn.move\",\n    \"src/dvn.move\",\n]"), "{lock}");
    let dir = p.dir.join(Repo::lib_dir("acme", "movey", &c));
    assert!(dir.join("src/Real.sol").is_file());
    assert!(!dir.join("initia/dvn.move").exists());
}

// ---------- Phase 4 ----------

/// Each package's installed tree is built once, into the store; `install` copies it from there
/// rather than rebuilding (here: without the pristine trees it would be rebuilt from).
#[test]
fn install_copies_the_tree_built_at_lock_time() {
    let w = World::new();
    lib(&w);
    let p = w.project("p");
    p.spm(&["add", "acme/lib", "--tag", "v1"]).ok();
    let before = p.lib_snapshot();
    let lock = p.read("spm.lock");
    for line in lock.lines().filter(|l| l.starts_with("installed = ")) {
        let h = line.trim_start_matches("installed = ").trim_matches('"');
        assert!(w.store("default").join("installed").join(h).is_dir(), "no cached tree for {h}");
    }
    std::fs::remove_dir_all(w.store("default").join("pristine")).unwrap();
    std::fs::remove_dir_all(p.dir.join("lib")).unwrap();
    p.spm(&["install"]).ok();
    assert_eq!(before, p.lib_snapshot());
}

/// `-q` keeps warnings and drops progress.
#[test]
fn quiet_mode_keeps_warnings_only() {
    let w = World::new();
    let g = w.repo("acme", "ghost");
    g.write("src/G.sol", &sol("contract G0 {}"));
    g.commit("main");
    g.git(&["checkout", "-q", "-b", "gone"]);
    g.write("src/G.sol", &sol("contract G {}"));
    let gone = g.commit("gone");
    g.git(&["checkout", "-q", "main"]);
    g.git(&["branch", "-q", "-D", "gone"]);
    let t = w.repo("acme", "top");
    t.write("foundry.toml", "[profile.default]\nremappings = [\"ghost/=lib/ghost/src/\"]\n");
    t.write("src/T.sol", &sol("import \"ghost/G.sol\";\n\ncontract T {}"));
    t.submodule("lib/ghost", "acme", "ghost", &gone);
    t.commit("top");
    let p = w.project("p");
    let out = p.spm(&["-q", "add", "acme/top"]).ok();
    assert!(!out.contains("resolving"), "progress shown with -q:\n{out}");
    assert!(out.contains("warning:") && out.contains("not on any branch or tag"), "warning missing with -q:\n{out}");
}

// ---------- follow-ups ----------

/// `spm gc` removes from the store what the kept projects' lockfiles don't use.
#[test]
fn gc_keeps_only_what_the_kept_projects_use() {
    let w = World::new();
    for name in ["one", "two"] {
        let r = w.repo("acme", name);
        r.write("src/X.sol", &sol("contract X {}"));
        r.commit(name);
    }
    let a = w.project("a");
    a.spm(&["add", "acme/one"]).ok();
    let b = w.project("b");
    b.spm(&["add", "acme/two"]).ok();
    let store = w.store("default");
    let has = |repo: &str| store.join("pristine/github/acme").join(repo).exists() && store.join("git/acme").join(format!("{repo}.git")).exists();
    assert!(has("one") && has("two"));

    // Keeping both: nothing either uses goes.
    let b_path = b.dir.display().to_string();
    a.spm(&["gc", "--keep", &b_path]).ok();
    assert!(has("one") && has("two"));

    // Keeping only `a`: `two` goes from every part of the store.
    let out = a.spm(&["gc"]).ok();
    assert!(out.contains("removed 1 package version(s) and 1 repository cache(s)"), "{out}");
    assert!(has("one"));
    assert!(!store.join("pristine/github/acme/two").exists() && !store.join("git/acme/two.git").exists());
    let installed: Vec<_> = std::fs::read_dir(store.join("installed")).unwrap().flatten().collect();
    assert_eq!(installed.len(), 1, "only `one`'s built tree is left");

    // `a` still installs from what's left; `b` fetches again.
    std::fs::remove_dir_all(a.dir.join("lib")).unwrap();
    a.spm(&["install"]).ok();
    std::fs::remove_dir_all(b.dir.join("lib")).unwrap();
    b.spm(&["install"]).ok();
}

/// A second spm process waits for the first to finish with the store instead of racing it.
#[test]
fn a_second_process_waits_for_the_store_lock() {
    let w = World::new();
    let r = w.repo("acme", "one");
    r.write("src/X.sol", &sol("contract X {}"));
    r.commit("one");
    let p = w.project("p");
    p.spm(&["add", "acme/one"]).ok();
    std::fs::remove_dir_all(p.dir.join("lib")).unwrap();

    // Hold the store's lock as another spm process would.
    let lock = std::fs::OpenOptions::new().read(true).write(true).open(w.store("default").join(".lock")).unwrap();
    lock.lock().unwrap();
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_spm"));
    cmd.current_dir(&p.dir).arg("install").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    w.env(&mut cmd);
    cmd.env("SPM_HOME", w.store("default"));
    let mut child = cmd.spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "spm ran while the store was locked");
    assert!(!p.dir.join("lib/github").exists());
    lock.unlock().unwrap();
    let out = child.wait_with_output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    assert!(text.contains("waiting for another spm process"), "{text}");
    assert!(p.dir.join("lib/github/acme/one").exists());
}

/// `--release` is gone (it silently behaved like `--tag`).
#[test]
fn release_flag_is_rejected() {
    let w = World::new();
    let p = w.project("p");
    let out = p.spm(&["add", "acme/x", "--release", "v1"]).err();
    assert!(out.contains("unexpected argument '--release'"), "{out}");
}
