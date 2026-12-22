//! What a caller asks of each mode.

use std::path::PathBuf;

/// Exact search.
#[derive(Debug, Clone, Default)]
pub struct GrepArgs {
    pub query: String,
    /// Treat the query as a regular expression.
    pub regex: bool,
    pub file_type: Option<String>,
    /// Name the files that match and nothing else.
    pub paths_only: bool,
    pub hidden: bool,
    /// Search what ignore files leave out.
    pub no_ignore: bool,
    pub path: Option<String>,
    /// Search this file alone. It lies in the root.
    pub file: Option<PathBuf>,
    pub glob: Option<String>,
}

/// Ranked file and path discovery.
#[derive(Debug, Clone, Default)]
pub struct FindArgs {
    pub query_parts: Vec<String>,
    pub file_type: Option<String>,
    pub paths_only: bool,
    pub debug_score: bool,
    pub max_files: usize,
    pub hidden: bool,
    pub no_ignore: bool,
    pub path: Option<String>,
    pub file: Option<PathBuf>,
    pub glob: Option<String>,
}

/// The structure of one file.
#[derive(Debug, Clone, Default)]
pub struct OutlineArgs {
    pub file: String,
    /// All items when it is not set.
    pub max_items: Option<usize>,
    pub path: Option<String>,
    /// A file that says what the model has already seen.
    pub context_json: Option<String>,
}

/// A trace with the relation query language.
#[derive(Debug, Clone, Default)]
pub struct SmartArgs {
    pub terms: Vec<String>,
    pub max_files: usize,
    pub max_regions: usize,
    pub full_region: FullRegionMode,
    pub debug_plan: bool,
    pub debug_score: bool,
    pub paths_only: bool,
    pub path: Option<String>,
    pub file: Option<PathBuf>,
    pub file_type: Option<String>,
    pub glob: Option<String>,
    pub hidden: bool,
    pub no_ignore: bool,
    pub context_json: Option<String>,
}

/// When a region is shown whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FullRegionMode {
    #[default]
    Auto,
    Always,
    Never,
}
