//! Between the protocol's types and this crate's.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};
use url::Url;

use crate::{Diagnostic, DiagnosticSeverity, FileEdit, Location, Symbol, TextEdit, WorkspaceEdit};

pub(super) fn position_params(path: &Path, line: u32, column: u32) -> Value {
    json!({
        "textDocument": { "uri": path_to_uri(path) },
        "position": {
            "line": line.saturating_sub(1),
            "character": column.saturating_sub(1),
        },
    })
}

pub(super) fn diagnostics_from_lsp(items: Vec<lsp_types::Diagnostic>, path: &Path) -> Vec<Diagnostic> {
    items
        .into_iter()
        .map(|diagnostic| Diagnostic {
            path: path.to_path_buf(),
            line: diagnostic.range.start.line.saturating_add(1),
            column: diagnostic.range.start.character.saturating_add(1),
            severity: severity_of(diagnostic.severity),
            message: diagnostic.message,
        })
        .collect()
}

pub(super) fn location_from_lsp(location: lsp_types::Location) -> Location {
    Location {
        path: uri_to_path(location.uri.as_str()).unwrap_or_default(),
        line: location.range.start.line.saturating_add(1),
        column: location.range.start.character.saturating_add(1),
    }
}

pub(super) fn symbol_information(info: lsp_types::SymbolInformation) -> Symbol {
    Symbol {
        name: info.name,
        kind: symbol_kind_name(info.kind),
        path: uri_to_path(info.location.uri.as_str()),
        line: info.location.range.start.line.saturating_add(1),
        column: info.location.range.start.character.saturating_add(1),
        children: Vec::new(),
    }
}

pub(super) fn document_symbol(symbol: lsp_types::DocumentSymbol, path: &Path) -> Symbol {
    Symbol {
        name: symbol.name,
        kind: symbol_kind_name(symbol.kind),
        path: Some(path.to_path_buf()),
        line: symbol.selection_range.start.line.saturating_add(1),
        column: symbol.selection_range.start.character.saturating_add(1),
        children: symbol
            .children
            .unwrap_or_default()
            .into_iter()
            .map(|child| document_symbol(child, path))
            .collect(),
    }
}

pub(super) fn severity_of(severity: Option<lsp_types::DiagnosticSeverity>) -> DiagnosticSeverity {
    use lsp_types::DiagnosticSeverity as LspSeverity;
    match severity {
        Some(value) if value == LspSeverity::WARNING => DiagnosticSeverity::Warning,
        Some(value) if value == LspSeverity::INFORMATION => DiagnosticSeverity::Information,
        Some(value) if value == LspSeverity::HINT => DiagnosticSeverity::Hint,
        _ => DiagnosticSeverity::Error,
    }
}

pub(super) fn symbol_kind_name(kind: lsp_types::SymbolKind) -> &'static str {
    use lsp_types::SymbolKind;
    match kind {
        SymbolKind::FILE => "file",
        SymbolKind::MODULE => "module",
        SymbolKind::NAMESPACE => "namespace",
        SymbolKind::PACKAGE => "package",
        SymbolKind::CLASS => "class",
        SymbolKind::METHOD => "method",
        SymbolKind::PROPERTY => "property",
        SymbolKind::FIELD => "field",
        SymbolKind::CONSTRUCTOR => "constructor",
        SymbolKind::ENUM => "enum",
        SymbolKind::INTERFACE => "interface",
        SymbolKind::FUNCTION => "function",
        SymbolKind::VARIABLE => "variable",
        SymbolKind::CONSTANT => "constant",
        SymbolKind::STRING => "string",
        SymbolKind::NUMBER => "number",
        SymbolKind::BOOLEAN => "boolean",
        SymbolKind::ARRAY => "array",
        SymbolKind::OBJECT => "object",
        SymbolKind::KEY => "key",
        SymbolKind::NULL => "null",
        SymbolKind::ENUM_MEMBER => "enum member",
        SymbolKind::STRUCT => "struct",
        SymbolKind::EVENT => "event",
        SymbolKind::OPERATOR => "operator",
        SymbolKind::TYPE_PARAMETER => "type parameter",
        _ => "symbol",
    }
}

pub(super) fn hover_text(contents: lsp_types::HoverContents) -> String {
    fn marked(value: lsp_types::MarkedString) -> String {
        match value {
            lsp_types::MarkedString::String(text) => text,
            lsp_types::MarkedString::LanguageString(lsp_types::LanguageString { language, value }) => {
                format!("```{language}\n{value}\n```")
            }
        }
    }

    match contents {
        lsp_types::HoverContents::Scalar(value) => marked(value),
        lsp_types::HoverContents::Array(values) => values.into_iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        lsp_types::HoverContents::Markup(markup) => markup.value,
    }
}

pub(super) fn language_id(path: &Path) -> &'static str {
    const IDS: &[(&[&str], &str)] = &[
        (&["rs"], "rust"),
        (&["ts", "mts", "cts"], "typescript"),
        (&["tsx"], "typescriptreact"),
        (&["js", "mjs", "cjs"], "javascript"),
        (&["jsx"], "javascriptreact"),
        (&["go"], "go"),
        (&["py"], "python"),
    ];
    let Some(ext) = path.extension().and_then(|extension| extension.to_str()) else {
        return "plaintext";
    };
    IDS.iter()
        .find(|(exts, _)| exts.iter().any(|candidate| ext.eq_ignore_ascii_case(candidate)))
        .map_or("plaintext", |(_, id)| *id)
}

pub(super) fn content_hash(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// Read a `WorkspaceEdit` from a server response.
///
/// `changes` (a URI map) and `documentChanges` (an ordered list) may both be
/// present; edits for the same file are merged in the order they were listed.
/// Resource operations inside `documentChanges` name no text edit and are
/// skipped, because the tool only applies text edits.
pub(super) fn parse_workspace_edit(value: &Value) -> Result<WorkspaceEdit> {
    let mut edit = WorkspaceEdit::default();
    if let Some(changes) = value.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            if let Some(path) = uri_to_path(uri) {
                push_file_edits(&mut edit, path, edits)?;
            }
        }
    }
    if let Some(changes) = value.get("documentChanges").and_then(Value::as_array) {
        for change in changes {
            let Some(path) = change
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .and_then(uri_to_path)
            else {
                continue;
            };
            if let Some(edits) = change.get("edits") {
                push_file_edits(&mut edit, path, edits)?;
            }
        }
    }
    Ok(edit)
}

pub(super) fn push_file_edits(edit: &mut WorkspaceEdit, path: PathBuf, edits: &Value) -> Result<()> {
    let Some(edits) = edits.as_array() else {
        return Ok(());
    };
    let mut text_edits = Vec::with_capacity(edits.len());
    for entry in edits {
        // An `AnnotatedTextEdit` wraps the real edit under `textEdit`.
        let entry = entry.get("textEdit").unwrap_or(entry);
        let Some(range) = entry.get("range") else {
            continue;
        };
        let (start_line, start_character) = parse_position(range.get("start"));
        let (end_line, end_character) = parse_position(range.get("end"));
        let new_text = entry
            .get("newText")
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_string);
        text_edits.push(TextEdit {
            start_line,
            start_character,
            end_line,
            end_character,
            new_text,
        });
    }
    if let Some(existing) = edit.files.iter_mut().find(|file| file.path == path) {
        existing.edits.extend(text_edits);
    } else {
        edit.files.push(FileEdit {
            path,
            edits: text_edits,
        });
    }
    Ok(())
}

/// A 0-based LSP position as `(line, character)`. A missing or oversized value
/// reads as zero, which no real edit uses.
pub(super) fn parse_position(value: Option<&Value>) -> (u32, u32) {
    fn unit(value: Option<&Value>) -> u32 {
        value
            .and_then(Value::as_u64)
            .map_or(0, |value| u32::try_from(value).unwrap_or(u32::MAX))
    }
    (
        unit(value.and_then(|position| position.get("line"))),
        unit(value.and_then(|position| position.get("character"))),
    )
}

pub(super) fn path_to_uri(path: &Path) -> String {
    match Url::from_file_path(path) {
        Ok(url) => url.to_string(),
        Err(()) => format!("file://{}", path.to_string_lossy().replace('\\', "/")),
    }
}

/// What tells one document from another in the diagnostics map.
///
/// A server may write the URI it was given in its own way: the servers built on
/// VS Code's library escape `(`, `[` and `@`, which this side leaves as they
/// are, and write a Windows drive in lower case. The path behind it is the same.
pub(super) fn document_key(uri: &str) -> String {
    let Some(path) = uri_to_path(uri) else {
        return uri.to_owned();
    };
    let mut key = path.to_string_lossy().into_owned();
    if key.as_bytes().get(1) == Some(&b':')
        && let Some(drive) = key.get_mut(..1)
    {
        drive.make_ascii_lowercase();
    }
    key
}

pub(super) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok().and_then(|url| url.to_file_path().ok())
}
