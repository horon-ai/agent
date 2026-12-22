"""A language server for tests: a line with "wrong" is an error, one with "odd" a warning.

Like real servers it reports twice, and finds nothing the first time.
"""

import json
import sys


def read():
    length = 0
    while line := sys.stdin.buffer.readline():
        name, _, value = line.partition(b":")
        if name.lower() == b"content-length":
            length = int(value)
        if not line.strip():
            return json.loads(sys.stdin.buffer.read(length))
    sys.exit(0)


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def report(uri, lines):
    found = [
        {
            "range": {"start": {"line": number, "character": 0}, "end": {"line": number, "character": 1}},
            "severity": 1 if "wrong" in line else 2,
            "message": line,
        }
        for number, line in enumerate(lines)
        if "wrong" in line or "odd" in line
    ]
    send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": found}})


while True:
    message = read()
    method, params = message.get("method"), message.get("params")
    if method in ("textDocument/didOpen", "textDocument/didChange"):
        document = params["textDocument"]
        text = params["contentChanges"][0]["text"] if "contentChanges" in params else document["text"]
        report(document["uri"], [])
        report(document["uri"], text.splitlines())
    elif method == "exit":
        sys.exit(0)
    elif "id" in message:
        send({"id": message["id"], "result": {"capabilities": {}} if method == "initialize" else None})
