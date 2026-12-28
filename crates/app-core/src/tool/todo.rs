#![cfg_attr(test, allow(clippy::await_holding_lock))]
use super::{Tool, ToolContext, ToolOutput};
use crate::bus::{Bus, BusEvent, TodoEvent};
use crate::protocol::{PlanEntryWire, ServerEvent};
use crate::todo::{
    GateObservation, GateObservationKind, SEVERE_INTENT_MISUNDERSTANDING,
    TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE, TodoGoal, TodoGoalChange, TodoGoalField, TodoItem, TodoPlan,
    TodoPlanChange, TodoPlanField, append_gate_observations, feedback_loop_passes, intent_understanding_passes,
    load_goals, load_plan, load_todos, save_goals, save_plan, save_todos, update_todo_review_cycle,
};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[path = "todo_blocked.rs"]
mod blocked;
#[path = "todo_update.rs"]
mod update;

pub struct TodoTool;

impl TodoTool {
    pub fn new() -> Self {
        Self
    }
}

/// Fold each incoming todo's confidence into its tool-maintained history.
///
/// The model reports `confidence` while working and `completion_confidence` at
/// completion. Each todo-tool write contributes at most one observation so a
/// single completion update cannot manufacture an apparent intermediate step.
/// The append-only trail lets downstream consumers distinguish an
/// evidence-driven rise (75 -> 85 -> 95 -> 100) from a bulk end-of-task stamp
/// (75 -> 100). Model-supplied `confidence_history` is ignored: the tool owns
/// this field.
fn merge_confidence_history(previous: &[TodoItem], incoming: &mut [TodoItem]) {
    let prior: HashMap<&str, &TodoItem> = previous.iter().map(|todo| (todo.id.as_str(), todo)).collect();
    for todo in incoming.iter_mut() {
        let previous_todo = prior.get(todo.id.as_str()).copied();
        let mut history = previous_todo
            .map(|prev| prev.confidence_history.clone())
            .unwrap_or_default();
        if history.is_empty()
            && let Some(value) = previous_todo.and_then(|prev| {
                if prev.status == "completed" {
                    prev.completion_confidence.or(prev.confidence)
                } else {
                    prev.confidence
                }
            })
        {
            history.push(value);
        }
        let observation = if todo.status == "completed" {
            todo.completion_confidence.or(todo.confidence)
        } else {
            todo.confidence
        };
        if let Some(value) = observation
            && history.last() != Some(&value)
        {
            history.push(value);
        }
        todo.confidence_history = history;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoInput {
    todos: Option<Vec<TodoItem>>,
    update: Option<Vec<Map<String, Value>>>,
    goals: Option<Vec<TodoGoal>>,
    plan: Option<TodoPlan>,
    #[serde(default)]
    #[allow(dead_code)]
    intent: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    accept_large_output: Option<bool>,
}

impl TodoInput {
    fn parse(input: Value) -> Result<Self> {
        Ok(serde_json::from_value(normalize_todo_input(input))?)
    }

    fn is_write(&self) -> bool {
        self.todos.is_some() || self.update.is_some() || self.goals.is_some() || self.plan.is_some()
    }

    /// The list this write leaves, from the one that was saved before it.
    fn next_list(&mut self, saved: &[TodoItem]) -> Result<Vec<TodoItem>> {
        let mut todos = match self.todos.take() {
            Some(todos) => {
                // `update` finds a todo by its id, so the second could never be finished.
                let mut ids = HashSet::new();
                if let Some(todo) = todos.iter().find(|todo| !ids.insert(todo.id.as_str())) {
                    bail!("two todos have the id {:?}; give each its own", todo.id);
                }
                todos
            }
            None => saved.to_vec(),
        };
        if let Some(changes) = self.update.take() {
            update::apply(&mut todos, changes)?;
        }
        if let Some(todo) = todos
            .iter()
            .find(|todo| crate::todo::canonical_todo_status(&todo.status).is_none())
        {
            bail!(
                "invalid todo status {:?}; expected one of: pending, in_progress, blocked, completed, cancelled",
                todo.status
            );
        }
        blocked::normalize(&mut todos)?;
        Ok(todos)
    }
}

/// Normalize a goal's group label: trimmed, with empty/whitespace collapsed
/// to `None` (the implicit goal of an ungrouped list).
fn goal_group_key(group: Option<&str>) -> Option<String> {
    group
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .map(str::to_string)
}

/// The plan a client renders from the stored todo list.
///
/// An ACP plan entry has three states, so a todo in any other state
/// (`cancelled` today) is left out instead of being shown as work that is still
/// pending; an unknown priority becomes `medium` rather than silently `high`.
/// A `blocked` item is shown as `pending`: it is open work that nobody is doing
/// right now, and calling it `in_progress` would claim progress the agent cannot
/// make. The blocker note rides on the todo itself, not on the plan entry.
fn plan_entries(todos: &[TodoItem]) -> Vec<PlanEntryWire> {
    todos
        .iter()
        .filter_map(|todo| {
            let status = match todo.status.trim().to_ascii_lowercase().as_str() {
                "pending" => "pending",
                "in_progress" => "in_progress",
                "blocked" => "pending",
                "completed" => "completed",
                _ => return None,
            };
            let priority = match todo.priority.trim().to_ascii_lowercase().as_str() {
                "high" => "high",
                "low" => "low",
                _ => "medium",
            };
            Some(PlanEntryWire {
                content: todo.content.clone(),
                priority: priority.to_string(),
                status: status.to_string(),
            })
        })
        .collect()
}

/// The plan a stored todo call showed an ACP client, rebuilt from history.
///
/// `todos` is the list as the calls before this one left it, and is brought up
/// to date. A live write sends `plan_entries` of the list it saved; a read sends
/// nothing, and neither does an input the tool rejects.
pub fn todo_call_plan(todos: &mut Vec<TodoItem>, input: &Value, output: &str) -> Option<Vec<PlanEntryWire>> {
    let mut params = TodoInput::parse(input.clone()).ok()?;
    if !params.is_write() {
        return None;
    }
    if params.todos.is_none() {
        // A result from before `update` existed opens with the stored list.
        let mut stored = serde_json::Deserializer::from_str(output).into_iter::<Vec<TodoItem>>();
        if let Some(Ok(stored)) = stored.next() {
            *todos = stored;
        } else if todos.is_empty() {
            return None;
        }
    }
    *todos = params.next_list(todos).ok()?;
    Some(plan_entries(todos))
}

/// Append `value` to `history` when it is a new observation.
///
/// One todo-tool write contributes at most one entry per score, so a single
/// bulk update cannot manufacture an apparent gradual climb.
fn record_score_observation<T: Copy + PartialEq>(history: &mut Vec<T>, value: Option<T>) {
    if let Some(value) = value
        && history.last() != Some(&value)
    {
        history.push(value);
    }
}

/// Merge incoming goal assessments with the stored ones.
///
/// Incoming goals win per group key; stored goals for groups the write does
/// not mention are retained (a todo update should not silently discard goal
/// assessments). Score histories are tool-maintained: whatever the model sends
/// for them is discarded in favor of the stored trail plus this write's
/// observation.
fn merge_goals(stored: &[TodoGoal], incoming: Option<Vec<TodoGoal>>) -> Vec<TodoGoal> {
    let Some(incoming) = incoming else {
        return stored.to_vec();
    };
    let mut merged: Vec<TodoGoal> = Vec::new();
    for mut goal in incoming {
        goal.group = goal_group_key(goal.group.as_deref());
        let previous = stored
            .iter()
            .find(|prev| goal_group_key(prev.group.as_deref()) == goal.group);
        goal.closed_feedback_loop_history = previous
            .map(|prev| prev.closed_feedback_loop_history.clone())
            .unwrap_or_default();
        goal.feedback_loop_relevance_history = previous
            .map(|prev| prev.feedback_loop_relevance_history.clone())
            .unwrap_or_default();
        goal.feedback_loop_coverage_history = previous
            .map(|prev| prev.feedback_loop_coverage_history.clone())
            .unwrap_or_default();
        goal.feedback_loop_traceability_history = previous
            .map(|prev| prev.feedback_loop_traceability_history.clone())
            .unwrap_or_default();
        goal.delivery_state_history = previous
            .map(|prev| prev.delivery_state_history.clone())
            .unwrap_or_default();
        // Field-level merge, matching `merge_plan`: a write that revises one
        // assessment must not silently erase the others. Without this the
        // turn-end digest would read a stale `None` and re-raise a point the
        // agent had already resolved.
        if let Some(prev) = previous {
            if goal.closed_feedback_loop.is_none() {
                goal.closed_feedback_loop = prev.closed_feedback_loop;
            }
            if goal.delivery_state.is_none() {
                goal.delivery_state = prev.delivery_state;
            }
            if goal.feedback_loop_relevance.is_none() {
                goal.feedback_loop_relevance = prev.feedback_loop_relevance;
            }
            if goal.feedback_loop_coverage.is_none() {
                goal.feedback_loop_coverage = prev.feedback_loop_coverage;
            }
            if goal.feedback_loop_traceability.is_none() {
                goal.feedback_loop_traceability = prev.feedback_loop_traceability;
            }
            if goal.difficulty.is_none() {
                goal.difficulty = prev.difficulty;
            }
            if goal.autonomy.is_none() {
                goal.autonomy = prev.autonomy;
            }
            if goal.iteration_maturity.is_none() {
                goal.iteration_maturity = prev.iteration_maturity;
            }
            if goal.feedback_loop.is_none() {
                goal.feedback_loop = prev.feedback_loop.clone();
            }
            if goal.stopping_evidence.is_none() {
                goal.stopping_evidence = prev.stopping_evidence.clone();
            }
        }
        record_score_observation(&mut goal.closed_feedback_loop_history, goal.closed_feedback_loop);
        record_score_observation(&mut goal.feedback_loop_relevance_history, goal.feedback_loop_relevance);
        record_score_observation(&mut goal.feedback_loop_coverage_history, goal.feedback_loop_coverage);
        record_score_observation(
            &mut goal.feedback_loop_traceability_history,
            goal.feedback_loop_traceability,
        );
        record_score_observation(&mut goal.delivery_state_history, goal.delivery_state);
        if let Some(slot) = merged.iter_mut().find(|existing| existing.group == goal.group) {
            *slot = goal;
        } else {
            merged.push(goal);
        }
    }
    for prev in stored {
        let key = goal_group_key(prev.group.as_deref());
        if !merged.iter().any(|goal| goal.group == key) {
            merged.push(prev.clone());
        }
    }
    merged
}

/// Drop retained goals whose todo group no longer exists in `todos`.
///
/// `merge_goals` deliberately keeps goals a write does not mention, so a
/// goals-only or partial update cannot erase assessments. But when the agent
/// moves on to a new task and replaces the todo list wholesale, goals from the
/// finished task have no todos left to describe and were shown indefinitely in
/// the todos panel (issue #695). Goals whose group still has a todo, and the
/// ungrouped goal for a flat list, are always kept.
fn prune_orphaned_goals(goals: Vec<TodoGoal>, todos: &[TodoItem]) -> Vec<TodoGoal> {
    if todos.is_empty() {
        return goals;
    }
    let live_groups: std::collections::HashSet<Option<String>> =
        todos.iter().map(|todo| goal_group_key(todo.group.as_deref())).collect();
    goals
        .into_iter()
        .filter(|goal| live_groups.contains(&goal_group_key(goal.group.as_deref())))
        .collect()
}

fn changed_goal_fields(before: Option<&TodoGoal>, after: Option<&TodoGoal>) -> Vec<TodoGoalField> {
    let mut fields = Vec::new();
    if before.and_then(|goal| goal.closed_feedback_loop) != after.and_then(|goal| goal.closed_feedback_loop) {
        fields.push(TodoGoalField::ClosedFeedbackLoop);
    }
    if before.and_then(|goal| goal.feedback_loop.as_ref()) != after.and_then(|goal| goal.feedback_loop.as_ref()) {
        fields.push(TodoGoalField::FeedbackLoop);
    }
    if before.and_then(|goal| goal.feedback_loop_relevance) != after.and_then(|goal| goal.feedback_loop_relevance) {
        fields.push(TodoGoalField::FeedbackLoopRelevance);
    }
    if before.and_then(|goal| goal.feedback_loop_coverage) != after.and_then(|goal| goal.feedback_loop_coverage) {
        fields.push(TodoGoalField::FeedbackLoopCoverage);
    }
    if before.and_then(|goal| goal.feedback_loop_traceability) != after.and_then(|goal| goal.feedback_loop_traceability)
    {
        fields.push(TodoGoalField::FeedbackLoopTraceability);
    }
    if before.and_then(|goal| goal.delivery_state) != after.and_then(|goal| goal.delivery_state) {
        fields.push(TodoGoalField::DeliveryState);
    }
    if before.and_then(|goal| goal.autonomy) != after.and_then(|goal| goal.autonomy) {
        fields.push(TodoGoalField::Autonomy);
    }
    if before.and_then(|goal| goal.iteration_maturity) != after.and_then(|goal| goal.iteration_maturity) {
        fields.push(TodoGoalField::IterationMaturity);
    }
    if before.and_then(|goal| goal.stopping_evidence.as_ref()) != after.and_then(|goal| goal.stopping_evidence.as_ref())
    {
        fields.push(TodoGoalField::StoppingEvidence);
    }
    fields
}

/// Merge the incoming plan-level intent assessment with the stored one.
///
/// User intention describes why the user asked for the work and should remain
/// stable while the agent revises its steps or scores, so an omitted intention
/// inherits the stored value. Sending an empty string clears it. The intent
/// score's history is tool-maintained, so a model-supplied trail is discarded.
fn merge_plan(stored: &TodoPlan, incoming: Option<TodoPlan>) -> TodoPlan {
    let Some(mut plan) = incoming else {
        return stored.clone();
    };
    if plan.user_intention.is_none() {
        plan.user_intention = stored.user_intention.clone();
    }
    if plan.understands_user_intent.is_none() {
        plan.understands_user_intent = stored.understands_user_intent;
    }
    plan.understands_user_intent_history = stored.understands_user_intent_history.clone();
    record_score_observation(&mut plan.understands_user_intent_history, plan.understands_user_intent);
    plan
}

fn plan_change(before: &TodoPlan, after: &TodoPlan) -> Option<TodoPlanChange> {
    let mut fields = Vec::new();
    if before.user_intention != after.user_intention {
        fields.push(TodoPlanField::UserIntention);
    }
    if before.understands_user_intent != after.understands_user_intent {
        fields.push(TodoPlanField::UnderstandsUserIntent);
    }
    (!fields.is_empty()).then(|| TodoPlanChange {
        before: Some(before.clone()),
        after: Some(after.clone()),
        fields,
    })
}

fn goal_changes(before: &[TodoGoal], after: &[TodoGoal]) -> Vec<TodoGoalChange> {
    let mut changes = Vec::new();
    for current in after {
        let key = goal_group_key(current.group.as_deref());
        let previous = before.iter().find(|goal| goal_group_key(goal.group.as_deref()) == key);
        let fields = changed_goal_fields(previous, Some(current));
        if !fields.is_empty() {
            changes.push(TodoGoalChange {
                before: previous.cloned(),
                after: Some(current.clone()),
                fields,
            });
        }
    }
    for previous in before {
        let key = goal_group_key(previous.group.as_deref());
        if after.iter().any(|goal| goal_group_key(goal.group.as_deref()) == key) {
            continue;
        }
        let fields = changed_goal_fields(Some(previous), None);
        if !fields.is_empty() {
            changes.push(TodoGoalChange {
                before: Some(previous.clone()),
                after: None,
                fields,
            });
        }
    }
    changes
}

/// Record the points this write would previously have interrupted on, and
/// return the rare continuation that is still worth sending immediately.
///
/// Previously both checks emitted a continuation on every applicable write for
/// as long as the score stayed low. That punished the common healthy case:
/// understanding of a request starts low and rises as the agent explores, so an
/// agent already resolving the ambiguity was repeatedly told to stop and go
/// resolve the ambiguity. On long iterative turns the same text reattached to
/// every todo call, spending reasoning on re-justifying the plan instead of on
/// the work.
///
/// So the checks are deferred: observations accumulate and are replayed once at
/// turn end by `build_gate_digest`. Deferred, not forgiven. A score that climbs
/// late is still raised, because the work done while it was low was never
/// governed by the better loop that arrived afterwards. The one exception is a
/// first plan write that scores severely low, where the agent is admitting it
/// does not know the task at all and a whole turn of wrong work cannot be undone
/// at turn end.
fn record_reframe_observations(
    plan: &TodoPlan,
    goals: &[TodoGoal],
    todos: &[TodoItem],
    previous: &[TodoItem],
) -> (Vec<GateObservation>, Vec<String>) {
    let mut observations = Vec::new();
    let mut immediate = Vec::new();
    let any_open = todos
        .iter()
        .any(|todo| todo.status != "completed" && todo.status != "cancelled");
    if any_open && !intent_understanding_passes(plan.understands_user_intent) {
        observations.push(GateObservation {
            kind: GateObservationKind::IntentUnderstanding,
            group: None,
            state: plan.understands_user_intent.map(|state| state.as_str().to_string()),
        });
        // Only on the first observation of the plan, so a persistently low
        // assessment is reported once at turn end rather than on every write.
        let first_assessment = plan.understands_user_intent_history.len() <= 1;
        if first_assessment
            && plan
                .understands_user_intent
                .is_some_and(|state| state <= SEVERE_INTENT_MISUNDERSTANDING)
        {
            immediate.push(TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE.to_string());
        }
    }
    let closed_now = crate::todo::groups_closed_by_update(previous, todos);
    for goal in goals {
        let group_open = todos.iter().any(|todo| {
            goal_group_key(todo.group.as_deref()) == goal.group
                && todo.status != "completed"
                && todo.status != "cancelled"
        });
        // A group this write closes counts too: a goal created and finished in
        // one step is otherwise never observed, and one-step completions are
        // where a weak feedback loop hides best.
        if !group_open && !closed_now.contains(&goal.group) {
            continue;
        }
        if !feedback_loop_passes(goal.closed_feedback_loop) {
            observations.push(GateObservation {
                kind: GateObservationKind::ClosedFeedbackLoop,
                group: goal.group.clone(),
                state: goal.closed_feedback_loop.map(|state| state.as_str().to_string()),
            });
        }
        if !crate::todo::feedback_loop_relevance_passes(goal) {
            observations.push(GateObservation {
                kind: GateObservationKind::FeedbackLoopRelevance,
                group: goal.group.clone(),
                state: goal.feedback_loop_relevance.map(|state| state.as_str().to_string()),
            });
        }
        if !crate::todo::feedback_loop_coverage_passes(goal) {
            observations.push(GateObservation {
                kind: GateObservationKind::FeedbackLoopCoverage,
                group: goal.group.clone(),
                state: goal.feedback_loop_coverage.map(|state| state.as_str().to_string()),
            });
        }
        if !crate::todo::feedback_loop_traceability_passes(goal) {
            observations.push(GateObservation {
                kind: GateObservationKind::FeedbackLoopTraceability,
                group: goal.group.clone(),
                state: goal.feedback_loop_traceability.map(|state| state.as_str().to_string()),
            });
        }
    }
    (observations, immediate)
}

/// What a write tells the model: it just sent the list, so only the counts.
fn saved_line(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "Saved. The list is empty.".to_string();
    }
    let counts: Vec<String> = ["in_progress", "pending", "blocked", "completed", "cancelled"]
        .iter()
        .map(|status| (status, todos.iter().filter(|todo| todo.status == **status).count()))
        .filter(|(_, count)| *count > 0)
        .map(|(status, count)| format!("{count} {status}"))
        .collect();
    format!("Saved {} todos: {}.", todos.len(), counts.join(", "))
}

/// The whole list, for a call that asked for it.
fn list_text(todos: &[TodoItem], plan: &TodoPlan, goals: &[TodoGoal]) -> Result<String> {
    let mut text = serde_json::to_string(todos)?;
    if *plan != TodoPlan::default() {
        text.push_str("\n\nPlan: ");
        text.push_str(&serde_json::to_string(plan)?);
    }
    if !goals.is_empty() {
        text.push_str("\n\nGoals: ");
        text.push_str(&serde_json::to_string(goals)?);
    }
    Ok(text)
}

fn build_todo_output(
    mut text: String,
    todos: Vec<TodoItem>,
    plan: TodoPlan,
    goals: Vec<TodoGoal>,
    plan_change: Option<TodoPlanChange>,
    goal_changes: Option<Vec<TodoGoalChange>>,
    continuations: impl IntoIterator<Item = String>,
) -> Result<ToolOutput> {
    let remaining = todos.iter().filter(|todo| todo.status != "completed").count();
    for continuation in continuations {
        text.push_str("\n\n");
        text.push_str(&continuation);
    }
    let mut metadata = json!({"todos": todos, "plan": plan, "goals": goals});
    if let Some(plan_change) = plan_change {
        metadata["plan_update"] = serde_json::to_value(plan_change)?;
    }
    if let Some(goal_changes) = goal_changes.filter(|changes| !changes.is_empty()) {
        metadata["goal_updates"] = serde_json::to_value(goal_changes)?;
    }
    Ok(ToolOutput::new(text)
        .with_title(format!("{} todos", remaining))
        .with_metadata(metadata))
}

/// Leniently normalize raw todo-tool arguments before strict deserialization.
///
/// Some providers (notably Claude tool calling) intermittently emit tool
/// arguments as JSON *strings* instead of native types: the whole `todos`
/// array as one stringified JSON blob, individual items as stringified
/// objects, or numeric fields like `confidence` as `"90"`. Strict
/// `serde_json::from_value` rejects these with `invalid type: string ...`,
/// failing the entire call (issue #357; same provider quirk as #106).
fn normalize_todo_input(mut input: Value) -> Value {
    let Some(obj) = input.as_object_mut() else {
        return input;
    };
    if let Some(plan) = obj.get_mut("plan") {
        if let Value::String(raw) = plan {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *plan = Value::Null;
            } else if let Ok(parsed @ (Value::Object(_) | Value::Null)) = serde_json::from_str::<Value>(trimmed) {
                *plan = parsed;
            }
        }
        if let Some(fields) = plan.as_object_mut() {
            for key in ["alignment_score", "user_intention_alignment", "understands_user_intent"] {
                if let Some(value) = fields.get_mut(key) {
                    coerce_empty_string_to_null(value);
                }
            }
        }
    }
    for key in ["todos", "update", "goals"] {
        let Some(entries) = obj.get_mut(key) else {
            continue;
        };

        // Whole array sent as a stringified JSON blob.
        if let Value::String(raw) = entries {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *entries = Value::Null;
            } else if let Ok(parsed @ (Value::Array(_) | Value::Null)) = serde_json::from_str::<Value>(trimmed) {
                *entries = parsed;
            }
        }

        if let Value::Array(items) = entries {
            // Parse stringified JSON objects before filling defaults so completed
            // fields and explicit IDs see every item in its object form.
            for item in items.iter_mut() {
                if let Value::String(raw) = item
                    && let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(raw.trim())
                {
                    *item = parsed;
                }
            }
            if key == "todos" {
                complete_todos(items);
            }
            for item in items.iter_mut() {
                let Some(fields) = item.as_object_mut() else {
                    continue;
                };
                if key != "goals"
                    && let Some(Value::String(status)) = fields.get_mut("status")
                    && let Some(canonical) = crate::todo::canonical_todo_status(status)
                {
                    *status = canonical.to_string();
                }
                for key in [
                    "confidence",
                    "completion_confidence",
                    "alignment_score",
                    "user_intention_alignment",
                    "closed_feedback_loop",
                    // Pre-rename aliases; some prompts and replayed transcripts
                    // still carry the old keys.
                    "hill_climbability",
                    "end_to_end_ownership",
                    "delivery_state",
                    "feedback_loop_relevance",
                    "feedback_loop_coverage",
                    "feedback_loop_traceability",
                    "difficulty",
                    "autonomy",
                ] {
                    if let Some(value) = fields.get_mut(key) {
                        coerce_empty_string_to_null(value);
                    }
                }
            }
        }
    }
    input
}

/// Give each todo of a new list what the model left out: a bare text becomes an
/// item, a numeric id becomes text, an item without a status waits, without a
/// priority has a medium one, and without an id gets its place in the list, or
/// the next free number.
fn complete_todos(items: &mut [Value]) {
    for item in items.iter_mut() {
        if let Value::String(text) = item {
            *item = json!({ "content": text });
        } else if let Some(fields) = item.as_object_mut()
            && let Some(Value::Number(id)) = fields.get("id")
        {
            let text = id.to_string();
            fields.insert("id".to_string(), json!(text));
        }
    }
    let is_missing = |value: Option<&Value>| -> bool {
        matches!(value, None | Some(Value::Null))
            || matches!(value, Some(Value::String(text)) if text.trim().is_empty())
    };
    let mut taken: HashSet<String> = items
        .iter()
        .filter_map(|item| item.get("id")?.as_str())
        .filter(|id| !id.trim().is_empty())
        .map(str::to_string)
        .collect();
    for (place, item) in (1..).zip(items.iter_mut()) {
        let Some(fields) = item.as_object_mut().filter(|fields| fields.contains_key("content")) else {
            continue;
        };
        for (name, value) in [("status", "pending"), ("priority", "medium")] {
            if is_missing(fields.get(name)) {
                fields.insert(name.to_string(), json!(value));
            }
        }
        if is_missing(fields.get("id")) {
            let mut number: usize = place;
            while !taken.insert(number.to_string()) {
                number += 1;
            }
            fields.insert("id".to_string(), json!(number.to_string()));
        }
    }
}

/// Coerce an empty or whitespace-only string to `null` so an omitted-but-sent
/// assessment reads as absent. Numeric legacy scores (ints, floats, numeric
/// strings) are handled by the semantic-state deserializers themselves, so no
/// numeric coercion is needed here anymore.
fn coerce_empty_string_to_null(value: &mut Value) {
    if let Value::String(raw) = value
        && raw.trim().is_empty()
    {
        *value = Value::Null;
    }
}

#[async_trait]
impl Tool for TodoTool {
    fn name(&self) -> &str {
        "todo"
    }

    fn description(&self) -> &str {
        // SECURITY/EVAL: This is model-visible calibration text. Keep it
        // deliberately handwritten. Never generate it from gate constants or
        // interpolate private thresholds, because that would teach the model
        // how to target the evaluator instead of reporting an honest assessment.
        "Keep the todo list the user watches live. For work with more than one step, send the \
         whole plan as `todos` before you start. After that send only what changed as `update`, in \
         the same response as your next tool call: in_progress when you start an item, completed \
         the moment it is done, new items as you find them. Without arguments it returns the list."
    }

    fn parameters_schema(&self) -> Value {
        let confidence = json!(["speculative", "plausible", "validated", "verified"]);
        let status = json!(["pending", "in_progress", "blocked", "completed", "cancelled"]);
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "todos": {
                    "type": "array",
                    "description": "The whole list; replaces the saved one.",
                    "items": {
                        "type": "object",
                        "required": ["content", "status", "priority", "id", "confidence"],
                        "properties": {
                            "content": {"type": "string"},
                            "status": {"type": "string", "enum": status},
                            "blocker": {
                                "type": "string",
                                "maxLength": 500,
                                "description": "Required for blocked: what it waits on, in one sentence."
                            },
                            "priority": {"type": "string", "description": "high, medium or low."},
                            "id": {"type": "string"},
                            "group": {
                                "type": "string",
                                "description": "One group per goal; omit for a flat list."
                            },
                            "confidence": {
                                "type": "string",
                                "enum": confidence,
                                "description": "Evidence that it can be completed correctly."
                            },
                            "completion_confidence": {
                                "type": "string",
                                "enum": confidence,
                                "description": "Evidence behind a completed item."
                            }
                        }
                    }
                },
                "update": {
                    "type": "array",
                    "description": "Changes to single todos: the id and only the fields that change, or a new todo.",
                    "items": {
                        "type": "object",
                        "required": ["id"],
                        "properties": {
                            "id": {"type": "string"},
                            "status": {"type": "string", "enum": status}
                        }
                    }
                },
                "plan": {
                    "type": "object",
                    "description": "Send on the first write and when your understanding changes.",
                    "required": ["user_intention", "understands_user_intent"],
                    "properties": {
                        "user_intention": {
                            "type": "string",
                            "description": "What the user wants and why."
                        },
                        "understands_user_intent": {
                            "type": "string",
                            "enum": ["uncertain", "partial", "clear", "complete"],
                            "description": "Report uncertain or partial when guessing."
                        }
                    }
                },
                "goals": {
                    "type": "array",
                    "description": "Honest assessment of each todo group; groups left out keep theirs.",
                    "items": {
                        "type": "object",
                        "required": ["closed_feedback_loop", "feedback_loop", "feedback_loop_relevance", "feedback_loop_coverage", "feedback_loop_traceability"],
                        "properties": {
                            "group": {"type": "string"},
                            "closed_feedback_loop": {
                                "type": "string",
                                "enum": ["absent", "weak", "usable", "strong", "closed"],
                                "description": "How far feedback_loop can verify the goal on its own."
                            },
                            "feedback_loop": {
                                "type": "string",
                                "description": "The check for each requirement."
                            },
                            "feedback_loop_relevance": {
                                "type": "string",
                                "enum": ["indirect", "synthetic", "representative", "acceptance_blocked", "acceptance_aligned"],
                                "description": "indirect: inspection or a proxy; synthetic: mocks, stubs or copied sources; representative: real interfaces, not the whole workflow; acceptance_blocked: tried, but an outside limit prevented a result; acceptance_aligned: the real build, integration test or user workflow passed."
                            },
                            "feedback_loop_coverage": {
                                "type": "string",
                                "enum": ["narrow", "main_paths", "edge_and_integration_paths"]
                            },
                            "feedback_loop_traceability": {
                                "type": "string",
                                "enum": ["unmapped", "partial", "complete"],
                                "description": "Requirements that map to a check and its result."
                            },
                            "delivery_state": {
                                "type": "string",
                                "enum": ["change_made", "integrated", "workflow_validated", "outcome_delivered"]
                            },
                            "difficulty": {
                                "type": "string",
                                "enum": ["trivial", "routine", "involved", "complex", "hard", "expert", "research", "open_ended"]
                            },
                            "autonomy": {
                                "type": "string",
                                "enum": ["requested_only", "necessary_followthrough", "proactive", "stewardship"],
                                "description": "How far the work went beyond the literal request."
                            },
                            "iteration_maturity": {
                                "type": "string",
                                "enum": ["not_started", "exploring", "improving", "plateau_unproven", "outcome_reached", "constraints_exhausted", "plateau_confirmed", "budget_exhausted"],
                                "description": "How far the loop was run and why it stopped."
                            },
                            "stopping_evidence": {
                                "type": "string",
                                "description": "Evidence for iteration_maturity."
                            }
                        }
                    }
                }
            }
        })
    }
    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let mut params = TodoInput::parse(input)?;
        let is_write = params.is_write();
        let operation = if is_write { "write" } else { "read" };
        let result = if is_write {
            let _lock = crate::todo::lock_todos(&ctx.session_id)?; // one writer per list
            let previous = load_todos(&ctx.session_id).unwrap_or_default();
            (|| {
                let mut todos = params.next_list(&previous)?;
                merge_confidence_history(&previous, &mut todos);
                let stored_goals = load_goals(&ctx.session_id).unwrap_or_default();
                let stored_plan = load_plan(&ctx.session_id).unwrap_or_default();
                let goals = prune_orphaned_goals(merge_goals(&stored_goals, params.goals), &todos);
                let plan = merge_plan(&stored_plan, params.plan);
                let (observations, nudges) = record_reframe_observations(&plan, &goals, &todos, &previous);
                // Best-effort: a failure to persist the observation log must not
                // fail the todo write itself. The cost is a missing reminder.
                if let Err(err) = append_gate_observations(&ctx.session_id, &observations) {
                    crate::logging::warn(&format!(
                        "[tool:todo] failed to record gate observations session_id={} error={}",
                        ctx.session_id, err
                    ));
                }
                // Assessment-only writes, especially quality-gate retries,
                // should render the fields that changed instead of repeating an
                // otherwise identical todo plan.
                let assessment_only = todos == previous;
                let concise_goal_changes =
                    (assessment_only && !stored_goals.is_empty()).then(|| goal_changes(&stored_goals, &goals));
                let concise_plan_change = assessment_only.then(|| plan_change(&stored_plan, &plan)).flatten();
                save_todos(&ctx.session_id, &todos)?;
                save_goals(&ctx.session_id, &goals)?;
                save_plan(&ctx.session_id, &plan)?;
                if let Err(err) = update_todo_review_cycle(&ctx.session_id, &previous, &todos) {
                    crate::logging::warn(&format!(
                        "[tool:todo] failed to update review cycle session_id={} error={}",
                        ctx.session_id, err
                    ));
                }

                Bus::global().publish(BusEvent::TodoUpdated(TodoEvent {
                    session_id: ctx.session_id.clone(),
                    todos: todos.clone(),
                }));

                // The plan belongs to the editor that renders it. Every other
                // client keeps the plan graph it already had, so this goes only
                // to the ACP connection's own sender (`acp_session::send`).
                crate::tool::acp_session::send(
                    &ctx.session_id,
                    ServerEvent::PlanUpdated {
                        entries: plan_entries(&todos),
                    },
                );

                build_todo_output(
                    saved_line(&todos),
                    todos,
                    plan,
                    goals,
                    concise_plan_change,
                    concise_goal_changes,
                    nudges,
                )
            })()
        } else {
            (|| {
                let todos = load_todos(&ctx.session_id)?;
                let goals = load_goals(&ctx.session_id).unwrap_or_default();
                let plan = load_plan(&ctx.session_id).unwrap_or_default();
                let text = list_text(&todos, &plan, &goals)?;
                build_todo_output(text, todos, plan, goals, None, None, Vec::new())
            })()
        };
        result.map_err(|err| {
            crate::logging::warn(&format!(
                "[tool:todo] operation failed operation={} session_id={} error={}",
                operation, ctx.session_id, err
            ));
            err
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx(session_id: &str) -> ToolContext {
        ToolContext {
            session_id: session_id.to_string(),
            message_id: session_id.to_string(),
            tool_call_id: "call".to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        }
    }

    /// Models leave out what they see no need for, or send bare texts.
    #[test]
    fn a_new_list_is_completed() {
        let mut input = TodoInput::parse(json!({"todos": [
            "first",
            {"id": "1", "content": "second", "status": "in_progress"},
            {"content": "third", "priority": "high"},
        ]}))
        .expect("a list");
        let todos = input.next_list(&[]).expect("todos");
        let seen: Vec<_> = todos
            .iter()
            .map(|todo| [&*todo.id, &*todo.content, &*todo.status, &*todo.priority])
            .collect();
        assert_eq!(
            seen,
            [
                ["2", "first", "pending", "medium"],
                ["1", "second", "in_progress", "medium"],
                ["3", "third", "pending", "high"],
            ]
        );
    }

    /// Issue #695, end to end through the real tool: finish task one, then
    /// start task two. What the todos panel renders (stored todos + goals) must
    /// describe task two only, with no leftovers from task one.
    #[tokio::test]
    async fn moving_to_a_new_task_replaces_what_the_todos_panel_shows() {
        let _guard = crate::storage::lock_test_env();
        let previous_home = std::env::var_os("HORON_HOME");
        let dir = tempfile::TempDir::new().expect("tempdir");
        crate::env::set_var("HORON_HOME", dir.path());
        let session = "issue-695-new-task";
        let tool = TodoTool::new();

        // Task one, completed. `end_to_end_ownership` clears the completion
        // gate so the write is actually stored.
        tool.execute(
            json!({
                "todos": [{
                    "content": "task one",
                    "status": "completed",
                    "priority": "high",
                    "id": "t1",
                    "group": "first task",
                    "confidence": 90,
                    "completion_confidence": 97,
                }],
                "plan": {"user_intention": "do task one", "understands_user_intent": 97},
                "goals": [{
                    "group": "first task",
                    "closed_feedback_loop": 97,
                    "end_to_end_ownership": 97,
                    "feedback_loop": "ran the checks",
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("first task write should succeed");
        assert_eq!(load_goals(session).expect("goals").len(), 1);

        // Task two: a fresh todo list in a new group.
        tool.execute(
            json!({
                "todos": [{
                    "content": "task two",
                    "status": "in_progress",
                    "priority": "high",
                    "id": "t2",
                    "group": "second task",
                    "confidence": 70,
                }],
                "goals": [{
                    "group": "second task",
                    "closed_feedback_loop": 80,
                    "feedback_loop": "run the new checks",
                }],
            }),
            test_ctx(session),
        )
        .await
        .expect("second task write should succeed");

        let todos = load_todos(session).expect("todos");
        assert_eq!(todos.len(), 1, "panel must show only the current task");
        assert_eq!(todos[0].group.as_deref(), Some("second task"));

        let goals = load_goals(session).expect("goals");
        assert_eq!(
            goals.len(),
            1,
            "the finished task's goal must not linger in the panel: {goals:?}"
        );
        assert_eq!(goals[0].group.as_deref(), Some("second task"));

        if let Some(home) = previous_home {
            crate::env::set_var("HORON_HOME", home);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
    }
}
