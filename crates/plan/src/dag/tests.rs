//! Invariant tests for the task-DAG engine, including a full simulator run that
//! reproduces the worked example in `packages/docs-site/reference/runtime/swarm-task-graph.mdx` section 9.

use super::sim::{self, WorkerAction};
use super::*;

fn spec(id: &str, kind: NodeKind) -> NodeSpec {
    NodeSpec::new(id, format!("task {id}"), kind)
}

fn dag(mode: Mode, specs: Vec<NodeSpec>) -> TaskGraph {
    let mut g = TaskGraph::new(mode);
    seed(&mut g, specs).expect("seed should succeed");
    g
}

// ----- seed validation -----

// ----- scheduling / ready set -----

// ----- ownership enforcement -----

// ----- dataflow on edges -----

// ----- deep-mode artifact validation -----

// ----- confidence: parsing, required rung, and the gate debt rule -----

// ----- composite expansion + gate insertion -----

// ----- full simulator: explore-then-act with gate-spawned gap -----

#[test]
fn simulator_runs_deep_graph_with_composite_and_gap_to_completion() {
    let mut g = dag(
        Mode::Deep,
        vec![
            spec("explore", NodeKind::Explore),
            spec("synth", NodeKind::Synthesize).depends_on(["explore"]),
        ],
    );

    // Scripted behavior:
    //  - "explore" decomposes once into two facets.
    //  - facet "explore.hot" decomposes once into a sub-child, then synthesizes.
    //  - the critique gate "explore::gate" spawns one gap node the first time.
    //  - everything else just completes.
    let mut expanded: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut gate_fired: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut worker = move |id: &str, kind: NodeKind, input: &str| -> WorkerAction {
        // Gate nodes: first time, find a gap and inject a node; second time, pass
        // with an artifact that accounts for every audited node (coverage rule).
        if kind == NodeKind::Critique || kind == NodeKind::Verify {
            if id == "explore::gate" && gate_fired.insert(id.to_string()) {
                return WorkerAction::InjectGap(vec![NodeSpec::new(
                    "explore.gap",
                    "cover the missed facet",
                    NodeKind::Explore,
                )]);
            }
            return WorkerAction::Complete(sim::gate_pass_artifact(input));
        }

        match id {
            "explore" if expanded.insert(id.to_string()) => WorkerAction::Expand(vec![
                spec("explore.geo", NodeKind::Explore),
                spec("explore.hot", NodeKind::Explore),
            ]),
            "explore.hot" if expanded.insert(id.to_string()) => {
                WorkerAction::Expand(vec![spec("explore.hot.udev", NodeKind::Explore)])
            }
            _ => WorkerAction::Complete(sim::deep_artifact(&format!("did {id}"))),
        }
    };

    let report = sim::run(&mut g, 8, 200, &mut worker).unwrap();

    assert!(!report.stalled, "graph should not stall: {report:?}");
    assert_eq!(report.failed, 0);
    assert!(g.all_terminal());

    // The gate-spawned gap node must exist and be done (comprehensiveness gate
    // converted a miss into graph).
    assert!(g.get("explore.gap").is_some(), "gate should have spawned a gap node");
    assert!(g.get("explore.gap").unwrap().is_done());

    // The composite nodes are expanded and completed via synthesis.
    assert!(g.get("explore").unwrap().expanded);
    assert!(g.get("explore").unwrap().is_done());
    assert!(g.get("explore.hot").unwrap().expanded);
    assert!(g.get("explore.hot").unwrap().is_done());

    // Downstream synthesis ran after explore completed.
    assert!(g.get("synth").unwrap().is_done());

    // The auto-inserted root gate audited the whole plan before it finished.
    let root_gate = g
        .nodes()
        .iter()
        .find(|n| n.is_gate && n.parent.is_none())
        .expect("deep seed must insert a root gate");
    assert!(root_gate.is_done());
}

// ----- dataflow surfaces every artifact field (the critique gate cheat code) -----

// ----- gate id never collides with a user-seeded node id -----

// ----- audit regression tests (2026-07-01 deep swarm audit) -----

// ----- unbounded-growth mechanics (root gate, coverage debt, stale scope) -----
