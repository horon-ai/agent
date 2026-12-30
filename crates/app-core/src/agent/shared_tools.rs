//! One copy of immutable session-frozen snapshots for every session that holds
//! the same value.
//!
//! A locked tool definition list carries its schema as a JSON tree, and each
//! session also freezes identical tool allow/deny sets, load tiers, static
//! prompt sources, and rendered prompt sections. Sessions of one daemon mostly
//! hold the same snapshots, so each value is looked up among the `Weak` entries
//! still in use before keeping a fresh allocation.

use super::ToolDefinition;
use super::memory_runtime::MemoryToolPolicyBaseline;
use crate::config::ToolLoadTiers;
use crate::prompt::{ContextInfo, StaticPromptSources};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError, Weak};

type AgentsMdSnapshot = (Option<Arc<str>>, ContextInfo);

static IN_USE: Mutex<Vec<Weak<[ToolDefinition]>>> = Mutex::new(Vec::new());
static IN_USE_STRING_SETS: Mutex<Vec<Weak<HashSet<String>>>> = Mutex::new(Vec::new());
static IN_USE_LOAD_TIERS: Mutex<Vec<Weak<ToolLoadTiers>>> = Mutex::new(Vec::new());
static IN_USE_STRINGS: Mutex<Vec<Weak<str>>> = Mutex::new(Vec::new());
static IN_USE_PROMPT_SOURCES: Mutex<Vec<Weak<StaticPromptSources>>> = Mutex::new(Vec::new());
static IN_USE_AGENTS_MD: Mutex<Vec<Weak<AgentsMdSnapshot>>> = Mutex::new(Vec::new());
static IN_USE_MEMORY_TOOL_POLICY: Mutex<Vec<Weak<MemoryToolPolicyBaseline>>> = Mutex::new(Vec::new());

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

fn share_sized<T: PartialEq>(pool: &Mutex<Vec<Weak<T>>>, value: T) -> Arc<T> {
    let mut entries = pool.lock().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|entry| entry.strong_count() > 0);
    if let Some(same) = entries.iter().filter_map(Weak::upgrade).find(|entry| **entry == value) {
        return same;
    }
    let shared = Arc::new(value);
    entries.push(Arc::downgrade(&shared));
    shared
}

/// The string set equal to `set` that another session holds, or `set` itself.
pub(crate) fn share_string_set(set: HashSet<String>) -> Arc<HashSet<String>> {
    share_sized(&IN_USE_STRING_SETS, set)
}

/// The optional string set shared among sessions with identical entries.
pub(crate) fn share_optional_string_set(set: Option<HashSet<String>>) -> Option<Arc<HashSet<String>>> {
    set.map(share_string_set)
}

/// The tool load tiers equal to `tiers` that another session holds, or `tiers` itself.
pub(crate) fn share_load_tiers(tiers: ToolLoadTiers) -> Arc<ToolLoadTiers> {
    share_sized(&IN_USE_LOAD_TIERS, tiers)
}

/// The text equal to `text` that another session holds, or `text` itself.
pub(crate) fn share_str(text: String) -> Arc<str> {
    let mut entries = IN_USE_STRINGS.lock().unwrap_or_else(PoisonError::into_inner);
    entries.retain(|entry| entry.strong_count() > 0);
    if let Some(same) = entries
        .iter()
        .filter_map(Weak::upgrade)
        .find(|entry| &**entry == text.as_str())
    {
        return same;
    }
    let shared: Arc<str> = text.into();
    entries.push(Arc::downgrade(&shared));
    shared
}

/// The static prompt sources equal to `sources` that another session holds, or `sources` itself.
pub(crate) fn share_static_prompt_sources(sources: StaticPromptSources) -> Arc<StaticPromptSources> {
    share_sized(&IN_USE_PROMPT_SOURCES, sources)
}

/// The AGENTS.md snapshot equal to `snapshot` that another session holds, or `snapshot` itself.
pub(super) fn share_agents_md_snapshot(snapshot: AgentsMdSnapshot) -> Arc<AgentsMdSnapshot> {
    share_sized(&IN_USE_AGENTS_MD, snapshot)
}

/// The memory tool policy baseline equal to `policy` that another session holds, or `policy` itself.
pub(super) fn share_memory_tool_policy(policy: MemoryToolPolicyBaseline) -> Arc<MemoryToolPolicyBaseline> {
    share_sized(&IN_USE_MEMORY_TOOL_POLICY, policy)
}
