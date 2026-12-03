//! Structural outline for large files: keep signatures and structure, elide
//! long bodies, so a whole-file read fits without losing the shape of the code.

use crate::{Lang, doc_for};
use ast_grep_core::Node;
use std::cmp::Reverse;

/// One rendered span of the outline, in ascending line order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub kept: bool,
    /// 1-based inclusive first line.
    pub start_line: usize,
    /// 1-based inclusive last line.
    pub end_line: usize,
}

/// Builds an outline of `source`: top-level item headers and closing lines are
/// kept, and any body longer than `min_body_lines` is elided.
///
/// Returns `None` when the language cannot be parsed or nothing would be
/// elided, because a summary that is identical to the file is not a summary.
pub fn summarize(source: &str, lang: Lang, min_body_lines: usize) -> Option<Vec<Segment>> {
    let total = source.lines().count();
    if total == 0 {
        return None;
    }
    let doc = doc_for(source, lang).ok()?;

    // Turn each long body into an elided hole. Restricting the walk to the
    // root's named children keeps the outline at item granularity instead of
    // drilling into nested statements.
    let mut holes: Vec<(usize, usize)> = Vec::new();
    collect_holes(doc.root(), total, min_body_lines, &mut holes);
    if holes.is_empty() {
        return None;
    }

    // Sorting by `(start, Reverse(end))` places any enclosing hole ahead of
    // holes nested inside it, so a single `max_end` sweep filters nested holes
    // and emits alternating kept/elided segments in O(H) after sorting.
    holes.sort_unstable_by_key(|&(start, end)| (start, Reverse(end)));
    let mut segments = Vec::with_capacity(holes.len() * 2 + 1);
    let mut cursor = 1usize;
    let mut max_end = 0usize;
    let mut any_elided = false;

    for (start, end) in holes {
        if start > end || end <= max_end {
            continue;
        }
        max_end = end;
        if cursor < start {
            segments.push(Segment {
                kept: true,
                start_line: cursor,
                end_line: start - 1,
            });
        }
        let hole_start = start.max(cursor);
        if hole_start <= end {
            segments.push(Segment {
                kept: false,
                start_line: hole_start,
                end_line: end,
            });
            any_elided = true;
            cursor = end + 1;
        }
    }

    if !any_elided {
        return None;
    }
    if cursor <= total {
        segments.push(Segment {
            kept: true,
            start_line: cursor,
            end_line: total,
        });
    }
    Some(segments)
}

fn collect_holes(
    node: Node<'_, ast_grep_core::tree_sitter::StrDoc<Lang>>,
    total: usize,
    min_body_lines: usize,
    holes: &mut Vec<(usize, usize)>,
) {
    for child in node.named_children() {
        let body = child.field("body").or_else(|| child.field("declaration_list"));
        if let Some(body) = body {
            let body_start = body.start_pos().line() + 1;
            let body_end = (body.end_pos().line() + 1).min(total);
            if body_end > body_start && body_end - body_start + 1 > min_body_lines {
                let hole_start = body_start + 1;
                let hole_end = body_end.saturating_sub(1);
                if hole_end >= hole_start {
                    holes.push((hole_start, hole_end));
                }
            }
            continue;
        }
        collect_holes(child, total, min_body_lines, holes);
    }
}
