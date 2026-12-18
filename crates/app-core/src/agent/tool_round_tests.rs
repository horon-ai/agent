use anyhow::Result;
use serde_json::{Value, json};
use std::sync::Arc;

use super::tool_round::{MAX_GROUP_MEMBERS, MAX_NETWORK_MEMBERS, ToolGroup, classify_call, plan_groups, plan_round};
use crate::message::ToolCall;
use crate::tool::{Registry, Tool, ToolContext, ToolEffects, ToolOutput};

enum Behavior {
    EchoCallId,
}

struct FakeTool {
    name: &'static str,
    effects: ToolEffects,
    behavior: Behavior,
}

#[async_trait::async_trait]
impl Tool for FakeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "tool_round test double"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn effects(&self) -> ToolEffects {
        self.effects
    }

    async fn execute(&self, _input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        match &self.behavior {
            Behavior::EchoCallId => Ok(ToolOutput::new(ctx.tool_call_id)),
        }
    }
}

async fn registry_with(tools: Vec<FakeTool>) -> Registry {
    let registry = Registry::empty();
    for tool in tools {
        registry
            .register(tool.name.to_string(), Arc::new(tool) as Arc<dyn Tool>)
            .await;
    }
    registry
}

fn call(id: &str, name: &str, key: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        input: json!({ "key": key }),
        intent: None,
        thought_signature: None,
    }
}

fn sizes(groups: &[ToolGroup]) -> Vec<usize> {
    groups.iter().map(ToolGroup::len).collect()
}

#[test]
fn grouping_splits_concurrent_runs_around_ordered_calls() {
    let effects = vec![
        ToolEffects::read(),
        ToolEffects::read(),
        ToolEffects::write().union(ToolEffects::process()),
        ToolEffects::read(),
        ToolEffects::read(),
        ToolEffects::read(),
    ];

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![2, 1, 3]);
    assert_eq!(
        groups,
        vec![
            ToolGroup { start: 0, end: 2 },
            ToolGroup { start: 2, end: 3 },
            ToolGroup { start: 3, end: 6 },
        ]
    );
}

#[test]
fn grouping_caps_a_concurrent_run_at_ten_members() {
    let effects = vec![ToolEffects::read(); 11];

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![MAX_GROUP_MEMBERS, 1]);
    assert_eq!(groups[0], ToolGroup { start: 0, end: 10 });
    assert_eq!(groups[1], ToolGroup { start: 10, end: 11 });
}

#[test]
fn grouping_caps_network_calls_at_four_members() {
    let effects = vec![ToolEffects::read().union(ToolEffects::network()); 5];

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![MAX_NETWORK_MEMBERS, 1]);
    assert_eq!(groups[0], ToolGroup { start: 0, end: 4 });
    assert_eq!(groups[1], ToolGroup { start: 4, end: 5 });
}

#[tokio::test]
async fn an_unclassified_call_is_treated_as_ordered() {
    // A name the registry cannot resolve has no declared effects, so every such
    // call is a barrier of its own and nothing in that round overlaps.
    let registry = registry_with(vec![FakeTool {
        name: "read",
        effects: ToolEffects::read(),
        behavior: Behavior::EchoCallId,
    }])
    .await;
    let calls = vec![
        call("a", "read", "a"),
        call("b", "definitely_not_a_tool", "b"),
        call("c", "also_not_a_tool", "c"),
    ];

    let mut effects = Vec::new();
    for round_call in &calls {
        effects.push(classify_call(&registry, "tool-round-unknown-session", round_call).await);
    }

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![1, 1, 1]);
}

#[tokio::test]
async fn the_network_cap_counts_aliased_network_names() {
    // A provider alias resolves to the same paid network tool, so five aliased
    // calls must split at four exactly like five canonical ones. The calls use
    // the namespaced old name, which resolves to `web_search`.
    let registry = registry_with(vec![FakeTool {
        name: "web_search",
        effects: ToolEffects::read().union(ToolEffects::network()),
        behavior: Behavior::EchoCallId,
    }])
    .await;
    let calls: Vec<ToolCall> = (0..5)
        .map(|index| call(&format!("c{index}"), "functions.websearch", "k"))
        .collect();

    let mut effects = Vec::new();
    for round_call in &calls {
        effects.push(classify_call(&registry, "tool-round-alias-session", round_call).await);
    }

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![MAX_NETWORK_MEMBERS, 1]);
    assert_eq!(groups[0], ToolGroup { start: 0, end: 4 });
    assert_eq!(groups[1], ToolGroup { start: 4, end: 5 });
}

#[test]
fn read_and_network_share_a_group_until_the_network_cap() {
    // Four network members is the cap, so this exercises the boundary itself:
    // reads fill the group alongside network calls right up to
    // MAX_NETWORK_MEMBERS, and the fifth network call has to start a new group.
    let mut effects = vec![ToolEffects::read(), ToolEffects::read(), ToolEffects::read()];
    effects.extend(vec![
        ToolEffects::read().union(ToolEffects::network());
        MAX_NETWORK_MEMBERS
    ]);
    effects.push(ToolEffects::read().union(ToolEffects::network()));

    let groups = plan_groups(&effects);

    assert_eq!(MAX_NETWORK_MEMBERS, 4, "the boundary this test asserts");
    assert_eq!(
        sizes(&groups),
        vec![3 + MAX_NETWORK_MEMBERS, 1],
        "the group fills to the network cap and the next network call starts another"
    );
    assert_eq!(groups[0], ToolGroup { start: 0, end: 7 });
    assert_eq!(groups[1], ToolGroup { start: 7, end: 8 });

    let filled = groups[0].range().filter(|index| effects[*index].networks()).count();
    assert_eq!(
        filled, MAX_NETWORK_MEMBERS,
        "the first group has to actually reach the cap, not stop short of it"
    );
    assert_eq!(
        groups[0].range().filter(|index| !effects[*index].networks()).count(),
        3,
        "plain reads share the same group as network calls"
    );
}

#[tokio::test]
async fn unknown_tool_effect_is_a_barrier() {
    // The registry knows `read`; the middle call names nothing. A barrier for
    // the unknown call is what keeps the two reads on either side apart.
    let registry = registry_with(vec![FakeTool {
        name: "read",
        effects: ToolEffects::read(),
        behavior: Behavior::EchoCallId,
    }])
    .await;
    let calls = vec![
        call("a", "read", "a"),
        call("b", "read", "b"),
        call("c", "no_such_tool", "c"),
        call("d", "read", "d"),
    ];

    let mut effects = Vec::new();
    for round_call in &calls {
        effects.push(classify_call(&registry, "tool-round-unknown-barrier", round_call).await);
    }
    assert_eq!(effects[2], ToolEffects::write());

    let groups = plan_groups(&effects);

    assert_eq!(sizes(&groups), vec![2, 1, 1]);
}

/// A tool whose reach depends on its input, like `read` of a remote path.
struct InputEffectsTool {
    name: &'static str,
}

#[async_trait::async_trait]
impl Tool for InputEffectsTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "per-input effects test double"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    fn effects_for_input(&self, input: &Value) -> ToolEffects {
        if input["remote"].as_bool().unwrap_or(false) {
            ToolEffects::read().union(ToolEffects::network())
        } else {
            ToolEffects::read()
        }
    }

    async fn execute(&self, _input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new(ctx.tool_call_id))
    }
}

#[tokio::test]
async fn plan_round_reads_the_effects_of_each_call_from_its_input() {
    // The tool is one `read`; only the input decides which calls spend a network
    // request. `plan_round` must therefore consult `effects_for_input` per call
    // rather than the tool's static effects, or all five would share one group.
    let registry = registry_of(vec![Arc::new(InputEffectsTool { name: "read" })]).await;
    let calls: Vec<ToolCall> = (0..5)
        .map(|index| ToolCall {
            id: format!("call-{index}"),
            name: "read".to_string(),
            input: json!({ "remote": true }),
            intent: None,
            thought_signature: None,
        })
        .collect();

    let groups = plan_round(&registry, "tool-round-per-input", &calls).await;

    assert_eq!(sizes(&groups), vec![MAX_NETWORK_MEMBERS, 1]);
    assert_eq!(groups[0], ToolGroup { start: 0, end: 4 });
    assert_eq!(groups[1], ToolGroup { start: 4, end: 5 });

    // A local read declares no network effect, so it joins the open group.
    let mixed = vec![
        ToolCall {
            id: "local-0".to_string(),
            name: "read".to_string(),
            input: json!({ "remote": false }),
            intent: None,
            thought_signature: None,
        },
        ToolCall {
            id: "remote-0".to_string(),
            name: "read".to_string(),
            input: json!({"remote": true}),
            intent: None,
            thought_signature: None,
        },
    ];
    let groups = plan_round(&registry, "tool-round-per-input", &mixed).await;
    assert_eq!(groups, vec![ToolGroup { start: 0, end: 2 }]);
}

async fn registry_of(tools: Vec<Arc<dyn Tool>>) -> Registry {
    let registry = Registry::empty();
    for tool in tools {
        registry.register(tool.name().to_string(), tool).await;
    }
    registry
}
