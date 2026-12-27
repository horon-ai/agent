//! A variable the command sets to a literal path is judged by that path, and
//! every spelling whose value could differ at the moment of use stays unknown.

use crate::{RiskContext, RiskLevel, assess};
use std::path::PathBuf;

fn ctx() -> RiskContext {
    RiskContext {
        working_dir: Some(PathBuf::from("/home/u/proj")),
        home_dir: Some(PathBuf::from("/home/u")),
        scratch_dir: Some(PathBuf::from("/home/u/.horon/scratch/s1")),
    }
}

fn level(command: &str) -> RiskLevel {
    assess(command, &ctx()).level
}

#[test]
fn a_literal_variable_is_judged_like_the_path_it_names() {
    for (with_variable, literal) in [
        (
            "D=$HORON_AGENT_SCRATCH_DIR/run; cat > $D/a.py <<'EOF'\nprint(1)\nEOF",
            "cat > /home/u/.horon/scratch/s1/run/a.py <<'EOF'\nprint(1)\nEOF",
        ),
        (
            "E=/home/u/proj/.hyper/evidence; cat > $E/3-x.txt",
            "cat > /home/u/proj/.hyper/evidence/3-x.txt",
        ),
        (
            "d=.hyper/qa\nmkdir -p \"$d\" && echo ok > \"$d/ev.txt\"",
            "mkdir -p .hyper/qa && echo ok > .hyper/qa/ev.txt",
        ),
        (
            "T=$HORON_AGENT_SCRATCH_DIR/trace.txt; : > $T",
            ": > /home/u/.horon/scratch/s1/trace.txt",
        ),
        (
            "D=$HORON_AGENT_SCRATCH_DIR/base; rm -rf \"$D\"",
            "rm -rf /home/u/.horon/scratch/s1/base",
        ),
        (
            "export B=/home/u/proj/build; rm -rf ${B}/out",
            "rm -rf /home/u/proj/build/out",
        ),
        ("A=/home/u/proj/a B=$A/b; rm -rf $B", "rm -rf /home/u/proj/a/b"),
        ("D=/home/u/proj/x && cat > $D/a", "cat > /home/u/proj/x/a"),
    ] {
        assert_eq!(level(with_variable), level(literal), "{with_variable:?}");
    }
    assert!(level("D=$HORON_AGENT_SCRATCH_DIR/run; cat > $D/a.py").runs_immediately());
    assert!(level("E=/home/u/proj/.hyper/evidence; cat > $E/3-x.txt").runs_immediately());
}

#[test]
fn a_resolved_variable_still_meets_the_protected_paths() {
    for command in [
        "D=/etc; rm -rf $D",
        "D=/home/u; rm -rf $D",
        "D=$HOME; rm -rf \"$D\"",
        "D=~/.ssh; rm -rf $D",
        "D=/home/u/proj/../../..; rm -rf $D",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
}

#[test]
fn a_value_that_may_differ_at_use_stays_unknown() {
    // Every path here is the workspace's own `build` directory, which would run
    // immediately as a literal, so each case only passes if `$D` stays unknown.
    assert!(level("rm -rf /home/u/proj/build").runs_immediately());
    for command in [
        // Not a literal.
        "D=$(pwd)/build; rm -rf $D",
        "D=`pwd`/build; rm -rf $D",
        "D=\"/home/u/proj/build /etc\"; rm -rf $D",
        "D=/home/u/proj/bu*; rm -rf $D",
        "D=; rm -rf $D/build",
        // Assigned conditionally, in a subshell, or after a pipe.
        "false && D=/home/u/proj/build; rm -rf $D",
        "test -d x || D=/home/u/proj/build; rm -rf $D",
        "(D=/home/u/proj/build); rm -rf $D",
        "(true; D=/home/u/proj/build; true); rm -rf $D",
        "echo $(D=/home/u/proj/build); rm -rf $D",
        "echo x | D=/home/u/proj/build; rm -rf $D",
        "D=/home/u/proj/build | cat; rm -rf $D",
        "D=/home/u/proj/build & rm -rf $D",
        "if true; then D=/home/u/proj/build; fi; rm -rf $D",
        "if true\nthen\nD=/home/u/proj/build\nfi\nrm -rf $D",
        "{ D=/home/u/proj/build; }; rm -rf $D",
        "f() { D=/home/u/proj/build; }; f; rm -rf $D",
        "while false; do D=/home/u/proj/build; done; rm -rf $D",
        // Used before the assignment runs.
        "rm -rf $D; D=/home/u/proj/build",
        // Rebound or read some other way.
        "D=/home/u/proj/build; D=/etc; rm -rf $D",
        "D=/home/u/proj/build; read D; rm -rf $D",
        "D=/home/u/proj/build; for D in /etc; do rm -rf $D; done",
        "D=/home/u/proj/build; unset D; rm -rf $D",
        "D=/home/u/proj/build; printf -v D %s /etc; rm -rf $D",
        "D=/home/u/proj/build; rm -rf ${D:-/etc}",
        "D=/home/u/proj/build; source env.sh; rm -rf $D",
        "D=/home/u/proj/build; . ./env.sh; rm -rf $D",
        "D=/home/u/proj/build; eval \"$X\"; rm -rf $D",
        "IFS=/; D=/home/u/proj/build; rm -rf $D",
        // A prefix assignment applies to that command only, after expansion.
        "D=/home/u/proj/build rm -rf $D",
        "env D=/home/u/proj/build rm -rf $D",
    ] {
        assert!(
            level(command) >= RiskLevel::Confirm,
            "{command:?} must keep `$D` unknown, got {:?}",
            level(command)
        );
    }
}

#[test]
fn loop_words_and_fresh_temporary_paths_are_known() {
    for command in [
        "for f in a b; do echo $f > gen_$f.txt; done",
        "for f in a b\ndo\n  echo x > \"out/${f}.txt\"\ndone",
        "for d in x y; do for f in 1 2; do : > $d/$f.log; done; done",
        "F=$(mktemp); echo hi > $F; rm \"$F\"",
        "D=\"$(mktemp -d)\" && cat > $D/a.py; rm -rf \"$D\"",
        "T=$(mktemp /tmp/run.XXXXXX); sort x > $T",
    ] {
        assert!(
            level(command).runs_immediately(),
            "{command:?} got {:?}",
            level(command)
        );
    }
    // The words are judged like literals, protected paths included.
    for command in [
        "for d in build /etc; do rm -rf $d; done",
        "for d in .. ../..; do rm -rf $d/..; done",
        "for s in ssh gnupg; do rm -rf ~/.$s; done",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    for command in [
        // Not a literal, or read outside the body, where it may be unset.
        "for f in *; do rm -rf $f; done",
        "for f in $LIST; do rm -rf $f; done",
        "for f in a b; do :; done; rm -rf $f/x",
        "if false; then for f in a; do :; done; fi; rm -rf $f/x",
        "for f in a b; do read f; rm -rf $f; done",
        "for f in a b; do f=/etc; rm -rf $f; done",
        "for f in a b; do for f in *; do rm -rf $f; done; done",
        "for f in a b; do eval \"$X\"; rm -rf $f; done",
        "for f in a b; do rm -rf ${f:-/etc}; done",
        // A `mktemp` that failed leaves the variable empty.
        "D=$(mktemp -d); rm -rf $D/etc",
        "D=$(mktemp -d); E=$D/x; rm -rf $E/..",
        "D=$(mktemp -d); rm -rf $D/*",
        "D=$(mktemp -d)/etc; rm -rf $D",
        // Another `mktemp`, or another place.
        "mktemp() { echo /etc; }; D=$(mktemp -d); rm -rf $D",
        "D=$(mktemp -d -p /etc); rm -rf $D",
        "D=$(mktemp -d); D=/etc; rm -rf $D",
    ] {
        assert!(
            level(command) >= RiskLevel::Confirm,
            "{command:?} got {:?}",
            level(command)
        );
    }
}

#[test]
fn only_the_exact_trusted_names_count_as_reassignment() {
    for command in [
        "export HORON_HOME=\"$PWD/.hyper/test-home\"; cargo test",
        "env HORON_HOME=/tmp/h horon --version",
        "CARGO_HOME=/tmp/c cargo build",
        "XDG_CACHE_HOME=/tmp/x ls",
    ] {
        assert_eq!(level(command), RiskLevel::Safe, "{command}");
    }
    for command in [
        "HOME=/tmp ls",
        "export HOME=/tmp; ls",
        "env HOME=/tmp ls",
        "x=1;HOME=/tmp ls",
        "HORON_AGENT_SCRATCH_DIR=/etc ls",
    ] {
        assert!(level(command) >= RiskLevel::Confirm, "{command}");
    }
}

#[test]
fn a_command_after_a_background_operator_is_assessed() {
    for command in ["true & rm -rf /", "echo hi & rm -rf ~", "sleep 1 &rm -rf /etc"] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    assert!(level("sleep 1 & rm -rf $UNKNOWN") >= RiskLevel::Confirm);
    assert!(level("cargo build 2>&1 | tail -5").runs_immediately());
    assert!(level("server --port 1 > /home/u/proj/log 2>&1 &").runs_immediately());
}

#[test]
fn a_command_behind_prefix_assignments_is_assessed() {
    for command in [
        "FOO=1 rm -rf ~",
        "A=1 B=2 rm -rf /",
        "if true; then X=1 rm -rf /etc; fi",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    assert!(level("LC_ALL=C rm -rf $UNKNOWN") >= RiskLevel::Confirm);
    assert!(level("RUST_LOG=debug cargo test").runs_immediately());
}

#[test]
fn reviewed_bypasses_stay_refused() {
    // Redirects that carry `&` keep their command whole.
    for command in [
        "rm -rf 2>&1 ~",
        "rm -rf foo &>/dev/null ~",
        "rm -rf >&2 ~",
        "rm -rf ~ |& cat",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    // A redirect or assignment before the program is not the program.
    for command in [
        ">/dev/null rm -rf ~",
        "2>/dev/null rm -rf ~",
        ">>log rm -rf ~",
        "<input rm -rf ~",
        "X+=1 rm -rf ~",
        "A[0]=1 rm -rf ~",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    // Every variable below may hold another value when `rm` runs, so it must
    // never be read as the literal that was assigned.
    for command in [
        "PWD=/home/u/proj/build; cd; rm -rf $PWD",
        "OLDPWD=/home/u/proj/build; cd ~; cd /tmp; rm -rf $OLDPWD",
        "REPLY=/home/u/proj/build; read <<< ~; rm -rf $REPLY",
        "_=/home/u/proj/build; echo ~; rm -rf $_",
        "DIR=/home/u/proj/build; printf -v DI''R %s ~; rm -rf $DIR",
        "DIR=/home/u/proj/build; unset DI''R; rm -rf $DIR/x",
        r"DIR=/home/u/proj/build; declare DI\R=/etc; rm -rf $DIR",
        "D=/home/u/proj/build:/etc; declare I''FS=:; rm -rf $D",
        r#"D=/home/u/proj/build; builtin eval "$(printf x)"; rm -rf $D"#,
        "D=/home/u/proj/build; command . ./env; rm -rf $D",
        "D=/home/u/proj/build; builtin source ./env; rm -rf $D",
        "time if false; then :; SHELL=/home/u/proj/build; fi; rm -rf $SHELL",
        "! while false; do D=/home/u/proj/build; done; rm -rf $D",
        "D=/home/u/proj/build; wait -p D; rm -rf $D",
    ] {
        assert!(
            level(command) >= RiskLevel::Confirm,
            "{command:?} got {:?}",
            level(command)
        );
    }
    // A bare or split spelling of a trusted name is still a reassignment.
    for command in ["printf -v HOME %s /tmp; ls", "H''OME=/tmp ls", "HOME+=/.. ls"] {
        assert!(level(command) >= RiskLevel::Confirm, "{command}");
    }
    // The output-only forms of those builtins still resolve.
    assert!(level(r"E=/home/u/proj/.hyper/ev; printf '%s\n' ok > $E/a.txt").runs_immediately());
}
