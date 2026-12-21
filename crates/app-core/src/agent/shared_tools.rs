//! One copy of a locked tool list for every session that sends the same one.
//!
//! A definition carries its schema as a JSON tree, which takes several times
//! the memory of its text. Sessions of one daemon mostly lock the same tools,
//! so the list is looked up among the ones still in use before it is kept.

use super::ToolDefinition;
use std::sync::{Arc, Mutex, PoisonError, Weak};

static IN_USE: Mutex<Vec<Weak<[ToolDefinition]>>> = Mutex::new(Vec::new());

/// The list equal to `tools` that another session holds, or `tools` itself.
pub(super) fn share(tools: Vec<ToolDefinition>) -> Arc<[ToolDefinition]> {
    let mut lists = IN_USE.lock().unwrap_or_else(PoisonError::into_inner);
    lists.retain(|list| list.strong_count() > 0);
    if let Some(same) = lists.iter().filter_map(Weak::upgrade).find(|list| **list == *tools) {
        return same;
    }
    let list: Arc<[ToolDefinition]> = tools.into();
    lists.push(Arc::downgrade(&list));
    list
}
