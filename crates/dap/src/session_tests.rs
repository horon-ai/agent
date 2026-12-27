//! A whole session against a scripted debugger, and one against debugpy.

use super::*;
use crate::adapter::Adapter;
use std::collections::BTreeMap;

/// Speaks the protocol the way debugpy does: `launch` is answered only after
/// `configurationDone`. It asks for a terminal once, which has to be refused.
///
/// Started with "gdb" it is like gdb 15: the program runs as soon as it is
/// launched, nothing can be asked while it runs, and a step that is impossible is
/// accepted without a word.
const FAKE: &str = r#"
import json, sys, time
def read():
    size = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit()
        if line == b"\r\n": break
        if line.lower().startswith(b"content-length:"): size = int(line.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(size))
def write(message):
    body = json.dumps({"seq": 0, **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body); sys.stdout.buffer.flush()
def event(name, **body): write({"type": "event", "event": name, "body": body})
def answer(to, **body): write({"type": "response", "request_seq": to["seq"], "success": True, "command": to["command"], "body": body})
def refuse(to, format, **variables):
    write({"type": "response", "request_seq": to["seq"], "success": False, "command": to["command"],
           "message": "short", "body": {"error": {"format": format, "variables": variables}}})
launch = None; line = 3; leaving = False; gdb = sys.argv[1:] == ["gdb"]; placed = 0; running = False
while True:
    m = read(); c = m.get("command"); a = m.get("arguments", {})
    if m["type"] == "response":
        assert m["success"] is False and m["command"] == "runInTerminal"
        event("output", category="stdout", output="hello\n")
        event("stopped", reason="exception" if leaving else "breakpoint", threadId=7)
    elif c == "initialize":
        answer(m, supportsConfigurationDoneRequest=True, supportsFunctionBreakpoints=True, supportsExceptionInfoRequest=True,
               exceptionBreakpointFilters=[{"filter": "raised"}, {"filter": "uncaught", "default": True}])
        if gdb: event("initialized")
    elif c == "launch" and gdb:
        assert placed == 1 and "env" not in a
        answer(m); time.sleep(0.2); event("process"); running = True
    elif running and c != "configurationDone": assert c == "threads"; refuse(m, "notStopped")
    elif c == "configurationDone" and gdb:
        assert running, "asked too early"
        refuse(m, "notStopped"); event("stopped", reason="signal", threadId=7); running = False
    elif c == "threads": answer(m, threads=[{"id": 7, "name": "main"}])
    elif c == "next" and gdb: answer(m)
    elif c == "continue" and gdb: answer(m); event("exited", exitCode=0); event("terminated")
    elif c == "launch" and a["program"].endswith("missing"): refuse(m, "no file {path}", path=a["program"])
    elif c == "launch" and a["program"].endswith("crash"): sys.stderr.write("out of luck\n"); sys.exit(1)
    elif c == "launch": launch = m; leaving = a["program"].endswith("leaves"); event("initialized")
    elif c == "setBreakpoints":
        placed += 1
        answer(m, breakpoints=[{"verified": b["line"] < 90, "line": b["line"] + (b["line"] == 5), "message": "past the end"} for b in a["breakpoints"]])
    elif c == "setFunctionBreakpoints": answer(m, breakpoints=[{"verified": True} for _ in a["breakpoints"]])
    elif c == "setExceptionBreakpoints": assert a["filters"] == ["uncaught"]; answer(m)
    elif c == "configurationDone":
        answer(m); answer(launch); write({"type": "request", "command": "runInTerminal", "arguments": {}})
    elif c == "stackTrace":
        answer(m, stackFrames=[{"id": 70, "name": "total", "line": line, "source": {"path": "/work/a.py"}}, {"id": 71, "name": "main", "line": 9}])
    elif c == "scopes":
        assert a["frameId"] == 70
        answer(m, scopes=[{"name": "Locals", "variablesReference": 1}, {"name": "CPU", "variablesReference": 2, "expensive": True}])
    elif c == "variables":
        answer(m, variables=[{"name": "special variables", "value": "", "variablesReference": 3}, {"name": "x", "value": "41", "type": "int", "variablesReference": 0}])
    elif c == "evaluate" and a["expression"] == "boom": refuse(m, "NameError")
    elif c == "evaluate": assert a["frameId"] == 71; answer(m, result="42", type="int", variablesReference=0)
    elif c == "exceptionInfo" and leaving: answer(m, exceptionId="SystemExit", details={"message": "3"})
    elif c == "exceptionInfo": answer(m, exceptionId="ValueError", details={"message": "bad"})
    elif c == "next": line += 1; event("stopped", reason="step", threadId=7); answer(m)
    elif c == "continue": answer(m); event("exited", exitCode=3); event("terminated")
    elif c == "disconnect": answer(m); sys.exit()
"#;

const PATIENCE: Duration = Duration::from_secs(20);

fn launch(program: &Path, cwd: &Path) -> Start {
    Start::Launch {
        program: Some(program.to_path_buf()),
        module: None,
        args: Vec::new(),
        cwd: cwd.to_path_buf(),
        env: BTreeMap::new(),
        stop_on_entry: false,
    }
}

fn at(path: &str, line: u32) -> Breakpoint {
    Breakpoint {
        place: Place::Line {
            path: path.into(),
            line,
        },
        condition: None,
    }
}

/// A session with the scripted debugger, which plays debugpy.
async fn fake(program: &str, breakpoints: Vec<Breakpoint>) -> Result<(Session, Vec<String>)> {
    play("debugpy", program, breakpoints).await
}

async fn play(part: &str, program: &str, breakpoints: Vec<Breakpoint>) -> Result<(Session, Vec<String>)> {
    let folder = tempfile::tempdir().expect("a folder");
    let script = folder.path().join("fake.py");
    std::fs::write(&script, FAKE).expect("the script");
    let python = horon_agent_platform::fs::find_on_path("python3")
        .or_else(|| horon_agent_platform::fs::find_on_path("python"))
        .expect("python");
    let adapter = Adapter::for_test(python, vec![script.to_string_lossy().into_owned(), part.to_string()]);
    Session::start(adapter, &launch(Path::new(program), folder.path()), breakpoints, &Ok).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_runs_stops_steps_and_ends() {
    let wanted = vec![at("/work/a.py", 3), at("/work/a.py", 5), at("/work/a.py", 99)];
    let (session, unset) = fake("/work/a.py", wanted).await.expect("a session");
    assert_eq!(
        unset,
        [
            "/work/a.py:5 was set on line 6",
            "/work/a.py:99 is not set: past the end"
        ]
    );

    let stopped = |reason: &str| {
        State::Stopped(Stop {
            reason: reason.to_string(),
            text: None,
            thread: 7,
        })
    };
    assert_eq!(session.settle(PATIENCE).await, stopped("breakpoint"));
    assert_eq!(session.take_output(), ("hello\n".to_string(), false));
    let stack = session.stack(None, 5).await.expect("the stack");
    assert_eq!((stack[0].name.as_str(), stack[0].line, stack.len()), ("total", 3, 2));
    let scopes = session.variables(0).await.expect("the variables");
    assert_eq!((scopes.len(), scopes[0].0.as_str()), (1, "Locals"));
    assert_eq!(
        (scopes[0].1[0].name.as_str(), scopes[0].1[0].value.as_str()),
        ("x", "41")
    );
    assert_eq!(session.evaluate("x + 1", 1).await.expect("a value").0.value, "42");
    let error = session.evaluate("boom", 1).await.expect_err("no such name");
    assert_eq!(error.to_string(), "`evaluate` failed: NameError");
    assert_eq!(session.exception(7).await.as_deref(), Some("ValueError: bad"));

    // The stop of this step comes before the answer to the request.
    session.resume("next", None).await.expect("a step");
    assert_eq!(session.settle(PATIENCE).await, stopped("step"));
    assert_eq!(session.stack(None, 1).await.expect("the stack")[0].line, 4);

    session.resume("continue", None).await.expect("goes on");
    assert_eq!(session.settle(PATIENCE).await, State::Ended { exit_code: Some(3) });
    assert!(
        session
            .stack(None, 1)
            .await
            .expect_err("no stack")
            .to_string()
            .contains("has ended")
    );
    session.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_exits_by_itself_is_not_stopped_at_its_exit() {
    let (session, _) = fake("/work/leaves", Vec::new()).await.expect("a session");
    assert_eq!(session.settle(PATIENCE).await, State::Ended { exit_code: Some(3) });
    session.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_cannot_start_says_why() {
    let error = fake("/work/missing", Vec::new()).await.err().expect("refused");
    assert_eq!(error.to_string(), "`launch` failed: no file /work/missing");
    let error = fake("/work/crash", Vec::new())
        .await
        .err()
        .expect("a crash")
        .to_string();
    assert!(error.contains("out of luck"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_runs_at_once_has_its_breakpoints() {
    let (session, _) = play("gdb", "/work/a", vec![at("/work/a.c", 3)])
        .await
        .expect("a session");
    let State::Stopped(stop) = session.settle(PATIENCE).await else {
        panic!("not stopped: {:?}", session.state());
    };
    assert_eq!(stop.reason, "signal");

    session.resume("next", None).await.expect("accepted");
    let State::Stopped(stop) = session.settle(PATIENCE).await else {
        panic!("taken for running: {:?}", session.state());
    };
    assert_eq!(stop.reason, "still at the same place");

    session.resume("continue", None).await.expect("goes on");
    // The 0 it tells is no exit code: a signal ended the program.
    assert_eq!(session.settle(PATIENCE).await, State::Ended { exit_code: None });
    session.stop().await;
}

/// lldb-dap and gdb, those that are there. The CI step that sets the variable
/// runs where a compiler and one of them are installed.
#[tokio::test(flavor = "multi_thread")]
async fn a_native_debugger_stops_a_real_program() {
    if std::env::var_os("HORON_TEST_NATIVE_DEBUGGER").is_none() {
        eprintln!("skipped: HORON_TEST_NATIVE_DEBUGGER is not set");
        return;
    }
    const SOURCE: &str = "#include <stdio.h>\nint total(int *items, int count) {\n  int n = 0;\n  for (int i = 0; i < count; i++)\n    n += items[i];\n  return n;\n}\nint main(void) {\n  int items[] = {1, 2, 3};\n  printf(\"%d\\n\", total(items, 3));\n  return 3;\n}\n";
    let folder = tempfile::tempdir().expect("a folder");
    let cwd = folder.path().canonicalize().expect("a real path");
    let (source, program) = (cwd.join("a.c"), cwd.join("a"));
    std::fs::write(&source, SOURCE).expect("the program");
    let built = std::process::Command::new("cc")
        .args(["-g", "-O0", "-o"])
        .args([&program, &source])
        .status();
    assert!(built.expect("a compiler").success());

    let start = launch(&program, &cwd);
    let mut found = 0;
    for name in ["lldb", "gdb"] {
        let Ok(adapter) = Adapter::find(Some(name), &start, &Ok).await else {
            continue;
        };
        found += 1;
        stop_twice(adapter, &start, &source).await;
    }
    assert!(found > 0, "no native debugger");
}

async fn stop_twice(adapter: Adapter, start: &Start, source: &Path) {
    let function = Breakpoint {
        place: Place::Function("total".into()),
        condition: None,
    };
    let line = at(source.to_str().expect("a path"), 6);
    let (session, unset) = Session::start(adapter, start, vec![function, line], &Ok)
        .await
        .expect("a session");
    assert_eq!(unset, Vec::<String>::new());
    for (line, n) in [(3, None), (6, Some("6"))] {
        let State::Stopped(_) = session.settle(PATIENCE).await else {
            panic!("not stopped: {:?}", session.state());
        };
        let stack = session.stack(None, 5).await.expect("the stack");
        assert_eq!(
            (stack[0].line, stack[1].name.contains("main")),
            (line, true),
            "{stack:?}"
        );
        if let Some(n) = n {
            let scopes = session.variables(0).await.expect("the variables");
            assert!(
                scopes
                    .iter()
                    .flat_map(|scope| &scope.1)
                    .any(|local| local.name == "n" && local.value == n),
                "{scopes:?}"
            );
        }
        session.resume("continue", None).await.expect("goes on");
    }
    assert_eq!(session.settle(PATIENCE).await, State::Ended { exit_code: Some(3) });
    session.stop().await;
}

/// The CI step that sets the variable installs debugpy first.
#[tokio::test(flavor = "multi_thread")]
async fn debugpy_stops_a_real_program() {
    if std::env::var_os("HORON_TEST_DEBUGPY").is_none() {
        eprintln!("skipped: HORON_TEST_DEBUGPY is not set");
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let cwd = folder.path().canonicalize().expect("a real path");
    let program = cwd.join("a.py");
    std::fs::write(&program, "def total(items):\n    n = 0\n    for i in items:\n        n += i\n    return n\n\nprint(total([1, 2]))\nraise ValueError('bad')\n").expect("the program");
    let start = launch(&program, &cwd);
    let adapter = Adapter::find(None, &start, &Ok).await.expect("debugpy");
    let breakpoint = Breakpoint {
        condition: Some("i == 2".into()),
        ..at(program.to_str().expect("a path"), 4)
    };
    let (session, _) = Session::start(adapter, &start, vec![breakpoint], &Ok)
        .await
        .expect("a session");
    let State::Stopped(stop) = session.settle(PATIENCE).await else {
        panic!("not stopped: {:?}", session.state());
    };
    assert_eq!(stop.reason, "breakpoint");
    assert_eq!(session.stack(None, 5).await.expect("the stack")[0].line, 4);
    let (value, parts) = session.evaluate("[n, i, items]", 0).await.expect("a value");
    assert_eq!(value.value, "[1, 2, [1, 2]]");
    assert!(
        parts.iter().any(|part| part.name == "0" && part.value == "1"),
        "{parts:?}"
    );

    session.resume("continue", None).await.expect("goes on");
    let State::Stopped(stop) = session.settle(PATIENCE).await else {
        panic!("the exception does not stop it: {:?}", session.state());
    };
    assert_eq!(stop.reason, "exception");
    assert!(session.exception(stop.thread).await.expect("its text").contains("bad"));
    assert!(session.take_output().0.contains('3'));
    session.stop().await;
}
