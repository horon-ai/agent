//! SQLite reads: `read app.db` lists tables with row counts, and
//! `read app.db:users` returns that table's schema plus a page of rows.
//!
//! The database logic lives in the base crate ([`horon_agent_base::sqlite_read`]);
//! this reader only decides what to show and pages it. Every query runs through
//! [`ReadOnlyDb`], which opens the file with `SQLITE_OPEN_READ_ONLY`, so a read
//! never writes to the database.
//!
//! `?limit=` and `?offset=` page the rows. Both are part of the path, so the
//! query string is stripped before the member name is looked up. A line selector
//! (`app.db:users:5-6`) and the `limit`, `offset`, `start_line` and `end_line`
//! parameters count rows the same way.

use super::{ReadInput, normalize_read_range};
use crate::tool::read_selector::{Selector, split_member_and_selector};
use crate::tool::{ToolContext, ToolOutput};
use anyhow::{Result, anyhow, bail};
use horon_agent_base::sqlite_read::{ReadOnlyDb, RowCount, TableInfo, TableSchema};
use std::path::{Path, PathBuf};

/// Default rows per page when the call names no `limit`.
const DEFAULT_ROW_LIMIT: usize = 50;
/// Maximum rows returned for one page so huge or wrapping limits stay bounded.
const MAX_ROW_LIMIT: usize = 500;
/// Longest table list rendered; the rest is a count, so a huge schema cannot
/// spend a whole context window.
const MAX_LISTED_TABLES: usize = 200;
/// Cells rendered per row line before the row is cut.
const MAX_CELLS_PER_ROW: usize = 24;

/// One parsed SQLite read request.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SqliteTarget {
    pub path: PathBuf,
    /// The database as the call wrote it, without the table and the page.
    pub address: String,
    pub table: Option<String>,
    pub selector: Selector,
    /// The text after `?`.
    pub query: Option<String>,
}

/// Whether `path` is a SQLite database: extension plus the 16-byte header.
pub(super) fn is_sqlite(path: &Path) -> bool {
    let has_extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            let extension = extension.to_ascii_lowercase();
            matches!(extension.as_str(), "sqlite" | "sqlite3" | "db" | "db3")
        });
    if !has_extension {
        return false;
    }
    // Opening a named pipe would wait for a writer.
    if !path.is_file() {
        return false;
    }
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut header = [0u8; 16];
    match std::io::Read::read_exact(&mut file, &mut header) {
        Ok(()) => horon_agent_base::sqlite_read::has_sqlite_magic(&header),
        Err(_) => false,
    }
}

/// Resolves `raw` to a database and an optional table, or `None` when the
/// request is not a SQLite read.
///
/// An existing file named exactly `raw` always wins, so a file whose name
/// contains a colon still reads as a file. Otherwise each colon is tried from
/// the right and the first prefix that is a SQLite database names the database.
pub(super) fn resolve(raw: &str, cwd: &Path) -> Result<Option<SqliteTarget>> {
    let whole = absolute(raw, cwd);
    if is_sqlite(&whole) {
        return Ok(Some(SqliteTarget {
            path: whole,
            address: raw.to_string(),
            table: None,
            selector: Selector::None,
            query: None,
        }));
    }
    for (index, _) in raw.rmatch_indices(':') {
        let (prefix, rest) = (&raw[..index], &raw[index + 1..]);
        if prefix.is_empty() || rest.is_empty() || rest.contains("://") {
            continue;
        }
        let candidate = absolute(prefix, cwd);
        if !is_sqlite(&candidate) {
            continue;
        }
        let (name, query) = match rest.split_once('?') {
            Some((name, query)) => (name, Some(query)),
            None => (rest, None),
        };
        let (table, selector) = split_member_and_selector(name)?;
        if table.is_empty() {
            continue;
        }
        return Ok(Some(SqliteTarget {
            path: candidate,
            address: prefix.to_string(),
            table: Some(table),
            selector,
            query: query.map(str::to_string),
        }));
    }
    Ok(None)
}

fn absolute(raw: &str, cwd: &Path) -> PathBuf {
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        cwd.join(candidate)
    }
}

/// Parses `limit=&offset=` from a query string, ignoring unknown keys.
///
/// A value that is not a positive number leaves that field at its default
/// rather than failing: a wrong page hint should not cost the caller the read,
/// and the rendered header always states the page that was actually used.
fn parse_page(query: Option<&str>) -> (usize, usize) {
    let mut limit = DEFAULT_ROW_LIMIT;
    let mut offset = 0usize;
    let Some(query) = query else {
        return (limit, offset);
    };
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let parsed = value.parse::<usize>();
        match (key, parsed) {
            ("limit", Ok(value)) if value > 0 => limit = value.min(MAX_ROW_LIMIT),
            ("offset", Ok(value)) => offset = value,
            ("limit" | "offset", Err(_)) => {}
            _ => {}
        }
    }
    (limit, offset)
}

/// The `(limit, offset)` of the rows a request names, out of `total` rows.
fn requested_rows(params: &ReadInput, target: &SqliteTarget, total: i64) -> Result<(usize, usize)> {
    let by_params =
        params.start_line.is_some() || params.end_line.is_some() || params.offset.is_some() || params.limit.is_some();
    let by_selector = !matches!(target.selector, Selector::None);
    if usize::from(by_params) + usize::from(by_selector) + usize::from(target.query.is_some()) > 1 {
        bail!(
            "Name the rows one way: `?limit=&offset=`, a selector (`table:N-M`), or start_line/end_line/offset/limit."
        );
    }
    if by_params {
        let range = normalize_read_range(params)?;
        let bounded = params.limit.is_some() || params.end_line.is_some();
        let limit = if bounded { range.limit } else { DEFAULT_ROW_LIMIT };
        return Ok((limit.clamp(1, MAX_ROW_LIMIT), range.offset));
    }
    let (limit, offset) = match &target.selector {
        Selector::None => parse_page(target.query.as_deref()),
        Selector::Lines { ranges, raw: false } if ranges.len() == 1 => {
            let (start, end) = ranges[0];
            let limit = end.map_or(DEFAULT_ROW_LIMIT, |end| end - start + 1);
            (limit, start - 1)
        }
        Selector::Tail {
            count,
            ranges,
            raw: false,
        } if ranges.is_empty() => (*count, usize::try_from(total)?.saturating_sub(*count)),
        _ => bail!("A table takes one range of rows: `table:N-M`, `table:N-`, or `table:-N` for the last N."),
    };
    Ok((limit.clamp(1, MAX_ROW_LIMIT), offset))
}

/// Reads one SQLite request end to end.
pub(super) fn read_sqlite(params: &ReadInput, ctx: &ToolContext, cwd: &Path) -> Result<ToolOutput> {
    let target = resolve(&params.file_path, cwd)?.ok_or_else(|| anyhow!("not a SQLite read: {}", params.file_path))?;
    // The policy judged the raw argument, which still carries a table name.
    crate::tool::path_policy::enforce_path("read", &target.path, ctx)?;

    let db = ReadOnlyDb::open(&target.path).map_err(|error| anyhow!("{}: {error}", params.file_path))?;

    let Some(table) = target.table.as_deref() else {
        let tables = db.tables()?;
        return Ok(
            ToolOutput::new(render_table_listing(&params.file_path, &tables)).with_title(params.file_path.clone())
        );
    };

    if !db.has_table(table)? {
        let available = db.tables()?;
        let names: Vec<&str> = available
            .iter()
            .take(MAX_LISTED_TABLES)
            .map(|table| table.name.as_str())
            .collect();
        bail!(
            "no table named {table:?} in {}. Tables: {}",
            target.path.display(),
            names.join(", ")
        );
    }

    let schema = db.schema(table)?;
    let columns = db.columns(table)?;
    let total = db.count_rows(table)?;
    let (limit, offset) = requested_rows(params, &target, total)?;
    let rows = db.rows(table, limit, offset)?;

    Ok(ToolOutput::new(render_table(
        &target.address,
        table,
        &schema,
        &columns,
        &rows,
        total,
        (limit, offset),
    ))
    .with_title(format!("{}:{table}", target.address)))
}

fn render_table_listing(requested: &str, tables: &[TableInfo]) -> String {
    let views = tables.iter().filter(|table| table.rows == RowCount::View).count();
    let views_note = match views {
        0 => String::new(),
        1 => " and 1 view".to_string(),
        views => format!(" and {views} views"),
    };
    let mut out = format!(
        "SQLite database: {requested}\n{} tables{views_note}:\n",
        tables.len() - views
    );
    for table in tables.iter().take(MAX_LISTED_TABLES) {
        let rows = match &table.rows {
            RowCount::Counted(rows) => format!("{rows} rows"),
            RowCount::View => "view".to_string(),
            RowCount::Unreadable(reason) => format!("cannot be read: {reason}"),
        };
        out.push_str(&format!("- {} ({rows})\n", table.name));
    }
    if tables.len() > MAX_LISTED_TABLES {
        out.push_str(&format!("- … {} more tables\n", tables.len() - MAX_LISTED_TABLES));
    }
    if tables.is_empty() {
        out.push_str("(no user tables)\n");
    }
    out
}

fn render_table(
    address: &str,
    table: &str,
    schema: &TableSchema,
    columns: &[String],
    rows: &[Vec<String>],
    total: i64,
    (limit, offset): (usize, usize),
) -> String {
    let mut out = format!("Table: {address}:{table}\n");
    match &schema.sql {
        Some(sql) => out.push_str(&format!("\nSchema:\n{sql}\n")),
        None => out.push_str("\nSchema: (no stored CREATE TABLE statement)\n"),
    }
    if !schema.columns.is_empty() {
        out.push_str("\nColumns:\n");
        for column in &schema.columns {
            let mut flags = Vec::new();
            if column.primary_key {
                flags.push("primary key".to_string());
            }
            if column.not_null {
                flags.push("not null".to_string());
            }
            if let Some(default) = &column.default {
                flags.push(format!("default {default}"));
            }
            let suffix = if flags.is_empty() {
                String::new()
            } else {
                format!(" ({})", flags.join(", "))
            };
            out.push_str(&format!("- {} {}{suffix}\n", column.name, column.decl_type));
        }
    }

    if rows.is_empty() {
        out.push_str(&format!(
            "\nRows (offset {offset}, limit {limit}):\n(no rows on this page)\n"
        ));
        out.push_str(&format!("{total} rows total.\n"));
        return out;
    }

    out.push_str(&format!("\nRows (offset {offset}, limit {limit}):\n"));
    out.push_str(&columns.join(" | "));
    out.push('\n');
    for row in rows {
        let cells: Vec<&str> = row.iter().take(MAX_CELLS_PER_ROW).map(String::as_str).collect();
        let extra = row.len().saturating_sub(cells.len());
        out.push_str(&cells.join(" | "));
        if extra > 0 {
            out.push_str(&format!(" | … {extra} more columns"));
        }
        out.push('\n');
    }
    let shown_end = offset.saturating_add(rows.len());
    out.push_str(&format!("{shown_end} of {total} rows shown.\n"));
    if (shown_end as i64) < total {
        out.push_str(&format!(
            "Next page: {address}:{table}?limit={limit}&offset={shown_end}\n"
        ));
    }
    out
}
