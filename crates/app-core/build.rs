use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo = manifest.join("../..");
    let docs_dir = repo.join("docs");
    println!("cargo:rerun-if-changed={}", docs_dir.display());

    // `docs/` is the agent-facing documentation `read horon://<path>` serves.
    // The developer reference lives on the documentation site and is not
    // bundled.
    let mut files = Vec::new();
    collect_markdown(&docs_dir, &mut files);
    files.sort();

    let mut generated = String::from("pub(crate) static HORON_AGENT_DOCS: &[(&str, &str)] = &[\n");
    for path in files {
        let relative = path.strip_prefix(&repo).expect("documentation is in repository");
        let relative = slash_path(relative);
        generated.push_str(&format!(
            "    ({relative:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../{relative}\"))),\n"
        ));
    }
    generated.push_str("];\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("horon_agent_docs.rs");
    if !matches!(fs::read_to_string(&out), Ok(existing) if existing == generated) {
        fs::write(out, generated).expect("write generated HoronAgent documentation corpus");
    }
}

fn collect_markdown(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_markdown(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            files.push(path);
        }
    }
}

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
