//! Exactly forge's resolution: foundry-config builds the project paths and remappings, then
//! foundry-compilers resolves the import graph. Same JSON shape as the first probe.
use foundry_compilers::{resolver::{parse::SolParser, Graph}, solc::SolcLanguage};
use foundry_config::Config;
use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).unwrap()).canonicalize().unwrap();
    let config = Config::load_with_root(&root).expect("config").sanitized();
    let paths = config.project_paths::<SolcLanguage>();
    let rel = |p: &Path| p.strip_prefix(&root).unwrap_or(p).display().to_string();
    let remaps: Vec<String> = paths.remappings.iter().map(|r| {
        let mut r = r.clone();
        if let Some(c) = &r.context { r.context = Some(rel(Path::new(c)).trim_end_matches('/').to_string() + "/"); }
        r.path = rel(Path::new(&r.path)) + if r.path.ends_with('/') { "/" } else { "" };
        r.to_string()
    }).collect();
    if std::env::args().nth(2).as_deref() == Some("--remaps-only") {
        println!("{}", serde_json::to_string(&remaps).unwrap());
        return;
    }
    let g = Graph::<SolParser>::resolve(&paths).expect("resolve");
    let n_input = g.input_nodes().count();
    let mut nodes = vec![];
    for i in 0..g.files().len() {
        let imports: Vec<String> = g.imported_nodes(i).iter().map(|j| rel(g.node(*j).path())).collect();
        nodes.push(serde_json::json!({"path": rel(g.node(i).path()), "input": i < n_input, "imports": imports}));
    }
    let (_, edges) = g.into_sources();
    let unresolved: Vec<_> = edges.unresolved_imports().iter().map(|(a, b)| serde_json::json!([a.display().to_string(), rel(b)])).collect();
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
        "remappings": remaps, "n_cfg": 0, "n_nested": 0,
        "include_paths": edges.include_paths().iter().map(|p| rel(p)).collect::<Vec<_>>(),
        "unresolved": unresolved, "nodes": nodes,
    })).unwrap());
}
