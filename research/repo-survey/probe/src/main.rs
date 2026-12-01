//! Replays forge's import resolution for a project and dumps the resolved graph as JSON.
use foundry_compilers::{
    artifacts::remappings::Remapping, resolver::parse::SolParser, resolver::Graph,
    ProjectPathsConfig,
};
use std::path::{Path, PathBuf};

fn read_cfg_remappings(dir: &Path) -> Vec<String> {
    let mut out = vec![];
    if let Ok(s) = std::fs::read_to_string(dir.join("foundry.toml")) {
        if let Ok(v) = s.parse::<toml::Table>() {
            if let Some(arr) = v
                .get("profile").and_then(|p| p.get("default"))
                .and_then(|d| d.get("remappings")).and_then(|r| r.as_array())
            {
                out.extend(arr.iter().filter_map(|x| x.as_str().map(String::from)));
            }
        }
    }
    if let Ok(s) = std::fs::read_to_string(dir.join("remappings.txt")) {
        out.extend(s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from));
    }
    out
}

/// Nested libraries' own config remappings, re-rooted and scoped to that library (context).
fn nested(root: &Path, rel: &Path, out: &mut Vec<Remapping>) {
    let libdir = root.join(rel).join("lib");
    let Ok(rd) = std::fs::read_dir(&libdir) else { return };
    for e in rd.flatten() {
        let sub = rel.join("lib").join(e.file_name());
        if !root.join(&sub).is_dir() { continue; }
        let ctx = format!("{}/", sub.display());
        for r in read_cfg_remappings(&root.join(&sub)) {
            if let Ok(mut m) = r.parse::<Remapping>() {
                let inner_ctx = m.context.take();
                m.context = Some(match inner_ctx { Some(c) => format!("{ctx}{c}"), None => ctx.clone() });
                m.path = format!("{ctx}{}", m.path);
                out.push(m);
            }
        }
        nested(root, &sub, out);
    }
}

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).unwrap()).canonicalize().unwrap();
    let mut remaps: Vec<Remapping> = read_cfg_remappings(&root).iter().filter_map(|r| r.parse().ok()).collect();
    let n_cfg = remaps.len();
    nested(&root, Path::new(""), &mut remaps);
    let n_nested = remaps.len() - n_cfg;
    let auto: Vec<Remapping> = Remapping::find_many(&root.join("lib")).into_iter().map(|mut r| {
        r.path = Path::new(&r.path).strip_prefix(&root).map(|p| p.display().to_string()).unwrap_or(r.path);
        if !r.path.ends_with('/') { r.path.push('/'); }
        r
    }).collect();
    // config remappings win over auto-detected ones with the same name (forge behaviour)
    for a in auto {
        if !remaps.iter().any(|r| r.name == a.name && r.context == a.context) { remaps.push(a); }
    }
    // solc semantics: longest context, then longest prefix
    remaps.sort_by(|a, b| {
        let ca = a.context.as_deref().unwrap_or("").len();
        let cb = b.context.as_deref().unwrap_or("").len();
        cb.cmp(&ca).then(b.name.len().cmp(&a.name.len()))
    });
    if std::env::args().nth(2).as_deref() == Some("--remaps-only") {
        println!("{}", serde_json::to_string(&remaps.iter().map(|r| r.to_string()).collect::<Vec<_>>()).unwrap());
        return;
    }
    let paths: ProjectPathsConfig<foundry_compilers::solc::SolcLanguage> = ProjectPathsConfig::builder()
        .sources(root.join("src")).tests(root.join("test")).scripts(root.join("script"))
        .libs([root.join("lib")]).remappings(remaps.clone()).build_with_root(&root);
    let g = Graph::<SolParser>::resolve(&paths).expect("resolve");
    let rel = |p: &Path| p.strip_prefix(&root).unwrap_or(p).display().to_string();
    let n_input = g.input_nodes().count();
    let n = g.files().len();
    let mut nodes = vec![];
    for i in 0..n {
        let imports: Vec<String> = g.imported_nodes(i).iter().map(|j| rel(g.node(*j).path())).collect();
        nodes.push(serde_json::json!({"path": rel(g.node(i).path()), "input": i < n_input, "imports": imports}));
    }
    let (_, edges) = g.into_sources();
    let unresolved: Vec<_> = edges.unresolved_imports().iter().map(|(a, b)| serde_json::json!([a.display().to_string(), rel(b)])).collect();
    let include_paths: Vec<String> = edges.include_paths().iter().map(|p| rel(p)).collect();
    let out = serde_json::json!({
        "remappings": remaps.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
        "n_cfg": n_cfg, "n_nested": n_nested,
        "include_paths": include_paths,
        "unresolved": unresolved,
        "nodes": nodes,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
