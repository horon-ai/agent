"""Prepare Horon's model list and adapt ACP tool events for Tern's native cards."""

import json
import os
import subprocess
import sys
import threading


def tool_input(name, data):
    """Add display fields only on the way to Tern, never on a tool request."""
    if name == 'bash' and data.get('intent'):
        data.setdefault('description', data['intent'])
    elif name == 'agentgrep':
        mode = data.get('mode', 'grep')
        if mode in ('grep', 'find'):
            if data.get('query'):
                data.setdefault('pattern', data['query'])
            return 'glob' if mode == 'find' else 'grep'
        if mode == 'locate':
            return 'find'
    elif name == 'task' and isinstance(data.get('tasks'), list):
        tasks = [t for t in data['tasks'] if isinstance(t, dict) and isinstance(t.get('task'), str)]
        if tasks:
            data.setdefault('prompt', '\n\n'.join(t['task'] for t in tasks))
            labels = [t['name'] for t in tasks if isinstance(t.get('name'), str)]
            if labels:
                data.setdefault('description', ', '.join(labels))
            if len(tasks) == 1 and tasks[0].get('agent'):
                data.setdefault('subagent_type', tasks[0]['agent'])
    elif name == 'edit' and isinstance(data.get('old_string'), str) and isinstance(data.get('new_string'), str):
        data.setdefault('edits', [{'old_string': data['old_string'], 'new_string': data['new_string']}])
    return name


def render_frame(frame, calls):
    # Most frames are text deltas. Keep their exact bytes, as well as all
    # permission exchanges, plan updates, diffs, attachments and unknown events.
    if b'"tool_call' not in frame:
        return frame
    try:
        message = json.loads(frame)
    except (ValueError, RecursionError):
        return frame
    if not isinstance(message, dict) or message.get('method') != 'session/update':
        return frame
    params = message.get('params')
    update = params.get('update') if isinstance(params, dict) else None
    if not isinstance(update, dict) or not isinstance(update.get('toolCallId'), str):
        return frame
    event = update.get('sessionUpdate')
    if event not in ('tool_call', 'tool_call_update'):
        return frame
    key = (params['sessionId'], update['toolCallId'])
    if event == 'tool_call':
        calls.pop(key, None)
    name = update.get('name') or calls.get(key)
    # Horon sends the name at start, complete arguments in a later patch,
    # and a separate result even for a completed call in session replay.
    if name not in ('bash', 'agentgrep', 'task', 'edit'):
        return frame
    calls[key] = name
    data = update.get('rawInput')
    if isinstance(data, dict):
        update['name'] = tool_input(name, data)
    result = update.get('rawOutput')
    if isinstance(result, dict):
        calls.pop(key, None)
        verdict = (update.get('_meta') or {}).get('horon-agent', {}).get('verdict')
        if verdict == 'failed' and update.get('status') == 'completed':
            update['status'] = 'failed'
        elif name != 'bash' and not isinstance(data, dict):
            return frame
        if name == 'bash' and isinstance(result.get('output'), str):
            # Only trust the formatter's trailer on a failed command. Output
            # printed by a successful command must not turn the card red.
            if update.get('status') == 'failed':
                _, marker, code = result['output'].rpartition('\n\nExit code: ')
                if marker and code.isascii() and code.isdecimal() and len(code) <= 9:
                    result.setdefault('exit_code', int(code))
    if not isinstance(data, dict) and not isinstance(result, dict):
        return frame
    return json.dumps(message, separators=(',', ':'), ensure_ascii=False).encode() + b'\n'


def initialize(agent):
    # Tern sends initialize first. Hold its response until the configured provider
    # has been probed, so the daemon can populate its initially lazy model catalog.
    request = sys.stdin.buffer.raw.readline()
    if not request:
        return
    agent.stdin.write(request)
    agent.stdin.flush()
    response = agent.stdout.readline()
    if not response:
        return
    result = json.loads(response).get('result', {})
    if result.get('protocolVersion') == 1 and any(
        method['id'] == 'horon-agent-credentials' for method in result.get('authMethods', [])
    ):
        # Horon's authenticate checks existing credentials. It cannot start a login,
        # approve a tool, create a saved session or send a prompt to the provider.
        probe = {'jsonrpc': '2.0', 'id': 'horon-ready', 'method': 'authenticate',
                 'params': {'methodId': 'horon-agent-credentials'}}
        agent.stdin.write(json.dumps(probe).encode() + b'\n')
        agent.stdin.flush()
        for frame in agent.stdout:
            if json.loads(frame).get('id') == probe['id']:
                break
            sys.stdout.buffer.write(frame)
    sys.stdout.buffer.write(response)
    sys.stdout.buffer.flush()


def send_input(stream):
    try:
        with stream:
            while chunk := os.read(0, 65536):
                stream.write(chunk)
                stream.flush()
    except BrokenPipeError:
        return


def main():
    with subprocess.Popen(['horon', 'acp', *sys.argv[1:]], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as agent:
        try:
            initialize(agent)
            threading.Thread(target=send_input, args=(agent.stdin,), daemon=True).start()
            calls = {}
            for frame in agent.stdout:
                sys.stdout.buffer.write(render_frame(frame, calls))
                sys.stdout.buffer.flush()
        except (BrokenPipeError, KeyboardInterrupt):
            agent.terminate()
        return agent.wait()


if __name__ == '__main__':
    sys.exit(main())
