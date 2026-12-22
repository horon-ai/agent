use super::*;
use std::path::Path;

#[test]
fn extracts_rust_functions_and_structs() {
    let text = "pub struct AuthStatus {}\n\npub fn auth_status() {}\nfn render_status_bar() {}\n";
    let structure = extract_file_structure(Path::new("src/auth/mod.rs"), "src/auth/mod.rs", text);
    assert_eq!(structure.language, "rust");
    assert_eq!(structure.role, "auth");
    assert!(structure.items.iter().any(|item| item.label == "AuthStatus"));
    assert!(structure.items.iter().any(|item| item.label == "auth_status"));
    assert!(structure.items.iter().any(|item| item.label == "render_status_bar"));
}

#[test]
fn extracts_rust_pub_crate_async_and_impl_items() {
    let text = concat!(
        "pub(crate) async fn render_status_bar() {}\n",
        "impl<T> StatusView<T> {}\n",
        "pub trait Renderable {}\n",
    );
    let structure = extract_file_structure(Path::new("src/ui/view.rs"), "src/ui/view.rs", text);
    assert!(structure.items.iter().any(|item| item.label == "render_status_bar"));
    assert!(structure.items.iter().any(|item| item.label == "StatusView<T>"));
    assert!(structure.items.iter().any(|item| item.label == "Renderable"));
}

#[test]
fn extracts_markdown_headings_without_regex() {
    let text = "# Title\ntext\n## Subtitle\n";
    let structure = extract_file_structure(Path::new("docs/test.md"), "docs/test.md", text);
    assert_eq!(structure.language, "markdown");
    assert!(structure.items.iter().any(|item| item.label == "Title"));
    assert!(structure.items.iter().any(|item| item.label == "Subtitle"));
}
