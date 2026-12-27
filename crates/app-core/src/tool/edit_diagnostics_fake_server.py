"""A language server for tests: a line with "wrong" is an error, one with "odd" a warning.

So is "needs x" while no open file says "has x".

Like real servers it reports twice, and finds nothing the first time. Like those
built on VS Code's library it escapes more of a URI than it was given. It says
nothing about a file with the line "silent", and it writes more to stderr than a
pipe holds, not all of it UTF-8.

Started with "answers" it is like rust-analyzer: it answers a question for a
file's diagnostics, at first only with "ask again", and reports on its own once,
after it has read the project.
"""

import json
import sys
import time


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


def wrong(line):
    needs = line.startswith("needs ") and "has " + line[6:]
    return "wrong" in line or bool(needs) and all(needs not in lines for lines in opened.values())


def find(lines):
    return [
        {
            "range": {"start": {"line": number, "character": 0}, "end": {"line": number, "character": 1}},
            "severity": 1 if wrong(line) else 2,
            "message": line,
        }
        for number, line in enumerate(lines)
        if wrong(line) or "odd" in line
    ]

def report(uri, lines):
    found = find(lines)
    for character in "()[]@":
        uri = uri.replace(character, "%%%02X" % ord(character))
    send({"method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": found}})


with open(sys.argv[0] + ".starts", "a") as starts:
    starts.write("x")
sys.stderr.buffer.write(b"\xff\xfe not UTF-8\n" * 20000)

answers = sys.argv[1:] == ["answers"]
opened = {}
asked = 0

while True:
    message = read()
    method, params = message.get("method"), message.get("params")
    if method in ("textDocument/didOpen", "textDocument/didChange"):
        document = params["textDocument"]
        text = params["contentChanges"][0]["text"] if "contentChanges" in params else document["text"]
        first = not opened
        opened[document["uri"]] = text.splitlines()
        if answers and first:
            send({"method": "$/progress", "params": {"token": "t", "value": {"kind": "begin", "title": "reading"}}})
            report(document["uri"], [])
            time.sleep(0.3)
            send({"method": "$/progress", "params": {"token": "t", "value": {"kind": "end"}}})
        if answers or "silent" in text:
            continue
        report(document["uri"], [])
        for uri, lines in opened.items():
            report(uri, lines)
    elif method == "exit":
        sys.exit(0)
    elif method == "textDocument/diagnostic":
        asked += 1
        if asked == 1:
            send({"id": message["id"], "error": {"code": -32801, "message": "content modified"}})
        else:
            found = find(opened[params["textDocument"]["uri"]])
            send({"id": message["id"], "result": {"kind": "full", "items": found}})
    elif "id" in message:
        send({"id": message["id"], "result": {"capabilities": {"diagnosticProvider": answers or None}} if method == "initialize" else None})
