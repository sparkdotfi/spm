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
    assert!(out.contains("only on branch `feature`"), "{out}");
    assert!(!p.dir.join("spm.lock").exists());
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

/// A submodule-based project using `acme/lib` through a remapping.
fn submodule_project<'a>(w: &'a World, name: &str, l: &str) -> Repo<'a> {
    let p = w.project(name);
    p.write("foundry.toml", "[profile.default]\nsrc = \"src\"\nlibs = [\"lib\"]\nremappings = [\"lib-x/=lib/lib/src/\"]\n");
    p.write("src/P.sol", &sol("import { Lib } from \"lib-x/Lib.sol\";\n\ncontract P is Lib {}"));
    p.submodule("lib/lib", "acme", "lib", l);
    p.commit("project");
    p
}

#[test]
fn migrate_writes_manifest_lock_and_relative_imports_in_place() {
    let w = World::new();
    let (_, l) = lib(&w);
    let p = submodule_project(&w, "p", &l);
    let out = p.spm(&["migrate", "--apply"]).ok();
    assert!(out.contains("using 2 local submodule checkout(s), 2 clean enough to resolve in place"), "{out}");
    assert!(p.read("spm.toml").contains(&format!("commit = \"{l}\"")));
    assert!(p.read("spm.lock").contains(&format!("github/acme/lib@{l}")));
    let src = p.read("src/P.sol");
    assert!(src.contains(&quoted(&format!("../{}/src/Lib.sol", Repo::lib_dir("acme", "lib", &l)))), "{src}");
}

#[test]
fn migrate_with_a_dirty_submodule_falls_back_to_the_store_with_the_same_lockfile() {
    let w = World::new();
    let (_, l) = lib(&w);
    let clean = submodule_project(&w, "clean", &l);
    clean.spm_with(&["migrate"], "a").ok();
    let dirty = submodule_project(&w, "dirty", &l);
    std::fs::write(dirty.dir.join("lib/lib/untracked.txt"), "x").unwrap();
    let out = dirty.spm_with(&["migrate"], "b").ok();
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
