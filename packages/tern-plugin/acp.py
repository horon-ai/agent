"""Prepare Horon's model list and add account limits for Tern.

Horon draws Tern's cards itself and says so at initialize. For an older build
that does not, this proxy adapts tool events and child sessions instead.
"""

import json
import os
import re
import subprocess
import sys
import threading
from pathlib import Path

# The installed entry point runs under python -I, without the working directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from live import Live
from usage import Quota, Spend


def tool_input(name, data):
    """Add display fields only on the way to Tern, never on a tool request."""
    if name in ('bash', 'task', 'monitor') and isinstance(data.get('intent'), str):
        data.setdefault('description', data['intent'])
    if name == 'read':
        path = data.get('file_path') or data.get('path')
        if isinstance(path, str) and path.startswith(('https://', 'http://')):
            data.setdefault('url', path)
        # Horon offsets are zero-based. Tern uses one-based inclusive bounds.
        if any(k in data for k in ('start_line', 'end_line', 'offset', 'limit')):
            offset = data.get('offset', 0)
            start = data.get('start_line', offset + 1 if isinstance(offset, int) else 1)
            if isinstance(start, int) and start > 0:
                data.setdefault('StartLine', start)
                end = data.get('end_line')
                if end is None and isinstance(data.get('limit'), int):
                    end = start + data['limit'] - 1
                if isinstance(end, int) and end >= start:
                    data.setdefault('EndLine', end)
    elif name == 'agentgrep':
        mode = data.get('mode', 'grep')
        if mode in ('grep', 'find'):
            data.setdefault('pattern', data.get('query') or data.get('glob') or '*')
            if mode == 'grep':
                data.setdefault('output_mode', 'files_with_matches' if data.get('paths_only') else 'content')
            return 'glob' if mode == 'find' else 'grep'
        if mode == 'locate':
            return 'find'
    elif name == 'ask' and isinstance(data.get('questions'), list):
        for q in data['questions']:
            if isinstance(q, dict) and q.get('multi') is True:
                q.setdefault('multiSelect', True)
    elif name == 'mcp_call' and data.get('server') and data.get('tool'):
        data.setdefault('arguments', {})
    elif name == 'task' and isinstance(data.get('tasks'), list):
        tasks = [t for t in data['tasks'] if isinstance(t, dict) and isinstance(t.get('task'), str)]
        if tasks:
            data.setdefault('prompt', '\n\n'.join(t['task'] for t in tasks))
            labels = [t['name'] for t in tasks if isinstance(t.get('name'), str)]
            if labels:
                data.setdefault('description', ', '.join(labels))
            if len(tasks) == 1 and tasks[0].get('agent'):
                data.setdefault('subagent_type', tasks[0]['agent'])
    return name


def horon_meta(value):
    meta = value.get('_meta')
    agent = meta.get('horon-agent') if isinstance(meta, dict) else None
    return agent if isinstance(agent, dict) else {}


def search_text(text):
    """Translate both agentgrep listings to Tern's path:line:match form."""
    header, _, body = text.partition('\n\n')
    total = re.fullmatch(r'query: .*\nmatches: (\d+) in \d+ files', header)
    if not total:
        return None
    if not body and total[1] == '0':
        return 'No matches found'
    rows = []
    count = 0
    for block in body.split('\n\n'):
        path, _, lines = block.partition('\n')
        if not path or not lines:
            return None
        for line in lines.splitlines():
            match = re.fullmatch(r'(      - @|  @|   ) (\d+) (.*)', line)
            if match:
                sep = ':' if match[1].endswith('@') else '-'
                rows.append(f'{path}{sep}{match[2]}{sep}{match[3]}')
                count += sep == ':'
            elif not line.startswith(('  symbols: ', '    - ')):
                return None
    # Keep omission notices and partial listings visible as text.
    return '\n'.join(rows) if rows and str(count) == total[1] else None


def card_text(name, text, update, data):
    if name == 'read':
        lines = text.splitlines()
        if lines and all(re.fullmatch(r' *\d+#(?:[a-f0-9]{4}|----):.*', line) for line in lines):
            return re.sub(r'(?m)^ *(\d+)#(?:[a-f0-9]{4}|----):', r'\1\t', text)
    elif name == 'ls':
        tree, _, footer = text.rpartition('\n\n')
        if tree and re.fullmatch(r'\d+ files, \d+ directories', footer):
            return re.sub(r'(?m)^( *)(?=\S)', r'\1- ', tree)
    elif name == 'grep' and not data.get('paths_only'):
        return search_text(text)
    elif name == 'glob' and not data.get('paths_only'):
        header = re.match(r'query: .*\ntop files: (\d+)(?:\n|$)', text)
        paths = re.findall(r'(?m)^\d+\. (.+)$', text)
        if header and header[1] == str(len(paths)):
            return '\n'.join(paths) or 'No files found'
    elif name == 'find' and text.startswith('locate: '):
        hits = re.findall(r'(?m)^\d+\. (.+):(\d+)-\d+  score [\d.]+  matched: ', text)
        if hits or '\nconfidence: none.' in text:
            root = data.get('path') if isinstance(data.get('path'), str) else '.'
            update['locations'] = [{'path': os.path.abspath(os.path.join(root, path)), 'line': int(line)}
                                   for path, line in hits if len(line) <= 9]
            return text
    elif name == 'web_search':
        sources = re.findall(r'(?m)^\d+\. \*\*(.+)\*\*\n   (https?://\S+)$', text)
        if sources:
            # Tern reads this compatibility field for an answer plus linked sources.
            hits = [{'title': title, 'url': url} for title, url in sources]
            meta = update.setdefault('_meta', {}).setdefault('claudeCode', {})
            meta.setdefault('toolResponse', {'results': [text, {'content': hits}]})
            return text
    elif (name == 'ask' and isinstance(data.get('questions'), list)
          and text.endswith('Every choice above was selected by the person answering.')):
        answers = {}
        for i, question in enumerate(data['questions'], 1):
            if not isinstance(question, dict) or not isinstance(question.get('question'), str):
                continue
            label = question['question']
            prefix = f"- {question.get('id') or 'q' + str(i)}: {label} -> "
            for line in text.splitlines():
                if line.startswith(prefix):
                    answers[label] = line[len(prefix):]
        if answers and len(answers) == len(data['questions']):
            update['rawInput'] = dict(data, answers=answers)
            return text
    # A specialized renderer with no matching fields may hide the entire
    # result. Keep the original body in a generic card instead.
    if name in ('ls', 'glob', 'find', 'web_search', 'ask') and text and not data.get('paths_only'):
        update['name'] = 'Horon ' + name
        return text
    return None


def adapt_call(params, calls):
    update = params.get('update')
    if not isinstance(update, dict) or not isinstance(params.get('sessionId'), str):
        return False
    event = update.get('sessionUpdate')
    if event == 'plan' and isinstance(update.get('entries'), list):
        # Horon sends a full plan between todo start and completion, including
        # during replay. Patch that card rather than creating a second list.
        active = [key for key, (tool, _, _) in calls.items()
                  if key[0] == params['sessionId'] and tool == 'todo']
        if len(active) != 1:
            return False
        key = active[0]
        params['update'] = {'sessionUpdate': 'tool_call_update', 'toolCallId': key[1],
                            'rawInput': {'todos': update['entries']}}
        return True
    if event not in ('tool_call', 'tool_call_update') or not isinstance(update.get('toolCallId'), str):
        return False
    key = (params['sessionId'], update['toolCallId'])
    if event == 'tool_call':
        calls.pop(key, None)
    original, name, data = calls.get(key, (None, None, {}))
    original = update.get('name') or original
    content = update.get('content') or []
    if not isinstance(content, list) or not all(isinstance(item, dict) for item in content):
        return False
    if isinstance(update.get('rawInput'), dict) and original in (
        'read', 'agentgrep', 'bash', 'task', 'ask', 'monitor', 'mcp_call'
    ):
        data = update['rawInput']
        name = tool_input(original, data)
        update['name'] = name
    else:
        name = name or original
    result = update.get('rawOutput')
    if not isinstance(result, dict):
        if original in ('read', 'agentgrep', 'bash', 'task', 'ls', 'ask', 'web_search', 'monitor', 'mcp_call',
                        'ast_edit', 'undo', 'redo', 'todo'):
            # Do not retain large command bodies or file contents for a whole session.
            keep = data if name == 'ask' else {k: data[k] for k in ('path', 'paths_only') if k in data}
            calls[key] = (original, name, keep)
        if name in ('ast_edit', 'undo', 'redo') and any(item.get('type') == 'diff' for item in content):
            update['name'] = 'edit'
            return True
        return 'rawInput' in update and 'name' in update
    calls.pop(key, None)
    verdict = horon_meta(update).get('verdict')
    changed = False
    if verdict in ('failed', 'rejected', 'interrupted') and update.get('status') == 'completed':
        update['status'] = 'failed'
        changed = True
    text = result.get('output')
    if not isinstance(text, str):
        return changed
    if update.get('status') == 'failed':
        if name == 'bash':
            code = re.search(r'\n\nExit code: ([0-9]{1,9})\Z', text)
            if code:
                result.setdefault('exit_code', int(code[1]))
                return True
        return changed
    if name not in ('read', 'ls', 'grep', 'glob', 'find', 'web_search', 'ask'):
        return changed
    for item in content:
        block = item.get('content')
        if (item.get('type') == 'content' and isinstance(block, dict)
                and block.get('type') == 'text' and block.get('text') == text):
            display = card_text(name, text, update, data)
            if display is not None:
                block['text'] = display
                return True
    return changed


def render_frame(frame, calls):
    # Keep text deltas, approvals and unknown messages byte-for-byte.
    if b'"tool_call' not in frame and b'"stopReason"' not in frame and b'"plan"' not in frame:
        return frame
    try:
        message = json.loads(frame)
    except (ValueError, RecursionError):
        return frame
    if not isinstance(message, dict):
        return frame
    result = message.get('result')
    if isinstance(result, dict) and 'stopReason' in result and 'usage' not in result:
        usage = horon_meta(result).get('usage')
        if not isinstance(usage, dict):
            return frame
        result['usage'] = usage
    elif message.get('method') == 'session/update':
        params = message.get('params')
        if not isinstance(params, dict) or not adapt_call(params, calls):
            return frame
    else:
        return frame
    return json.dumps(message, separators=(',', ':'), ensure_ascii=False).encode() + b'\n'


def display_version(info):
    # Already installed agents may report the Cargo package version instead
    # of their release tag. Ask the same executable once, never a registry.
    if not isinstance(info, dict) or info.get('name') != 'horon-agent':
        return
    try:
        line = subprocess.check_output(['horon', '--version'], stdin=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, timeout=2, text=True)
    except (OSError, subprocess.SubprocessError):
        return
    match = re.match(r'horon(?:-agent)?\s+v?(\d+\.\d+\.\d+(?:[-+][\w.\-+]+)?)(?:\s|$)', line)
    if match:
        info['version'] = match[1]


def initialize(agent):
    """Pass the handshake on. True when Horon draws Tern's cards itself."""
    # Tern sends initialize first. Hold its response until the configured provider
    # has been probed, so the daemon can populate its initially lazy model catalog.
    request = sys.stdin.buffer.readline()
    if not request:
        return False
    init = json.loads(request)
    if init.get('method') == 'initialize' and isinstance(init.get('params'), dict):
        params = init['params']
        version = params.get('protocolVersion')
        if isinstance(version, int) and version >= 1:
            capabilities = params.setdefault('clientCapabilities' if version == 1 else 'capabilities', {})
            if isinstance(capabilities, dict):
                # An older build knows only the transcript this proxy draws from.
                capabilities.setdefault('_meta', {}).setdefault('horon-agent', {}).update(
                    taskTranscript=True, nativePresentation=True)
                request = encode(init)
    agent.stdin.write(request)
    agent.stdin.flush()
    response = agent.stdout.readline()
    if not response:
        return False
    handshake = json.loads(response)
    result = handshake.get('result', {})
    changed = False
    native = False
    if isinstance(result, dict):
        capabilities = (
            result.get('agentCapabilities')
            if isinstance(result.get('agentCapabilities'), dict)
            else result.get('capabilities')
        )
        if isinstance(capabilities, dict):
            native = horon_meta(capabilities).get('nativePresentation') is True
            capabilities['quota'] = {}
            changed = True
        if 'agentInfo' in result or 'info' in result:
            display_version(result.get('agentInfo') or result.get('info'))
            changed = True
    if changed:
        response = encode(handshake)
    if isinstance(result, dict) and isinstance(result.get('protocolVersion'), int) and result['protocolVersion'] >= 1 and any(
        isinstance(method, dict)
        and (method.get('id') == 'horon-agent-credentials' or method.get('methodId') == 'horon-agent-credentials')
        for method in (result.get('authMethods') or [])
    ):
        # Horon's authenticate checks existing credentials. It cannot start a login,
        # approve a tool, create a saved session or send a prompt to the provider.
        probe = {'jsonrpc': '2.0', 'id': 'horon-ready', 'method': 'authenticate',
                 'params': {'methodId': 'horon-agent-credentials'}}
        agent.stdin.write(json.dumps(probe).encode() + b'\n')
        agent.stdin.flush()
        for frame in agent.stdout:
            parsed = json.loads(frame)
            if parsed.get('id') == probe['id']:
                break
            if parsed.get('method') != '_horon_agent/server_event':
                sys.stdout.buffer.write(frame)
    sys.stdout.buffer.write(response)
    sys.stdout.buffer.flush()
    return native


def encode(message):
    return json.dumps(message, ensure_ascii=False, separators=(',', ':')).encode() + b'\n'


def settings(home):
    try:
        import tomllib
        with (home / 'config.toml').open('rb') as source:
            config = tomllib.load(source)
        provider = config.get('provider', {}).get('default_provider', '')
        # The generated file spells out both defaults. They are not a choice.
        generated = {'profile': 'standard', 'tool_profile': 'acp'}
        acp = {key: value for key, value in config.get('acp', {}).items() if generated.get(key) != value}
        # Follow the terminal's tool set when the user has not separately
        # selected an editor profile. Explicit restrictions always win.
        if 'tool_profile' not in acp:
            acp['tool_profile'] = os.environ.get('HORON_AGENT_TOOL_PROFILE') or config.get('tools', {}).get('profile', 'core')
        return provider, acp
    except (ImportError, OSError, ValueError, AttributeError):
        return '', {}


class Bridge:
    def __init__(self, home, provider):
        self.home = home
        self.provider = provider
        self.output = threading.Lock()
        self.quota = Quota(self.send)
        self.calls = {}
        self.sessions = {}
        self.spend = {}
        self.native = False

    def send(self, message):
        frame = message if isinstance(message, bytes) else encode(message)
        with self.output:
            sys.stdout.buffer.write(frame)
            sys.stdout.buffer.flush()

    def send_input(self, stream):
        try:
            with stream:
                for frame in sys.stdin.buffer:
                    if b'quota/status' in frame:
                        request = json.loads(frame)
                        if request.get('method') == 'quota/status' and 'id' in request:
                            self.quota.request(request['id'])
                            continue
                    stream.write(frame)
                    stream.flush()
        except BrokenPipeError:
            return

    def select(self, session, options):
        model = next((o.get('currentValue') for o in options if o.get('category') == 'model'), None)
        if isinstance(model, str):
            self.spend[session].select(model, self.provider)
            if self.provider in ('magpie', 'magpie-plugin') or os.environ.get('HORON_TERN_QUOTA_PROVIDER'):
                self.quota.refresh(session, model)

    def frames(self, frame):
        if not any(token in frame for token in (b'"_horon_agent/', b'"session/update"', b'"result"')):
            yield frame
            return
        message = json.loads(frame)
        if not isinstance(message, dict):
            yield frame
            return
        method = message.get('method', '')
        params = message.get('params') or {}
        result = message.get('result')
        if method.startswith('_horon_agent/'):
            # Raw events include provider diagnostics and copies of visible
            # messages. Only the selected presentation data may leave here.
            if method == '_horon_agent/server_event' and not self.native:
                session = params.get('sessionId')
                event = params.get('event')
                if session in self.sessions and isinstance(event, dict):
                    if event.get('type') == 'tokens':
                        self.spend[session].record(event)
                    else:
                        yield from self.sessions[session].raw(event)
            return
        if isinstance(result, dict) and isinstance(result.get('sessionId'), str):
            session = result['sessionId']
            self.sessions.setdefault(session, Live(session, self.home))
            self.spend.setdefault(session, Spend(self.home))
            self.select(session, result.get('configOptions', []))
        if method != 'session/update':
            yield frame if self.native else render_frame(frame, self.calls)
            return
        session, event = params.get('sessionId'), params.get('update')
        if not isinstance(session, str) or not isinstance(event, dict):
            yield frame
            return
        # Replay can arrive before session/load returns.
        if session not in self.sessions:
            self.sessions[session] = Live(session, self.home)
            self.spend[session] = Spend(self.home)
        kind = event.get('sessionUpdate')
        if kind == 'config_option_update':
            self.select(session, event.get('configOptions', []))
        elif kind == 'usage_update':
            spend = self.spend[session]
            if self.provider in ('magpie', 'magpie-plugin') and 'used' in event and 'size' in event:
                self.quota.refresh(session, spend.model, {'used': event['used'], 'size': event['size']})
            elif spend.pending is not None:
                event.setdefault('cost', spend.pending)
                spend.pending = None
            yield message
            return
        elif self.native:
            yield frame
            return
        elif kind in ('tool_call', 'tool_call_update'):
            call_id = event.get('toolCallId')
            if not isinstance(call_id, str):
                yield frame
                return
            key = (session, call_id)
            name = event.get('name') or self.calls.get(key, (None,))[0]
            live = self.sessions[session]
            if adapt_call(params, self.calls):
                yield message
            else:
                yield frame
            yield from live.tool(event, name)
            return
        elif kind == 'plan' and adapt_call(params, self.calls):
            yield message
            return
        yield frame


def main():
    home = Path(os.environ.get('HORON_HOME') or Path.home() / '.horon')
    provider, acp = settings(home)
    env = os.environ.copy()
    env.setdefault('HORON_AGENT_ACP_PROFILE', acp.get('profile', 'extended'))
    if acp.get('tool_profile'):
        env.setdefault('HORON_AGENT_ACP_TOOL_PROFILE', acp['tool_profile'])
    bridge = Bridge(home, provider)
    with subprocess.Popen(['horon', 'acp', *sys.argv[1:]], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, env=env) as agent:
        try:
            bridge.native = initialize(agent)
            threading.Thread(target=bridge.send_input, args=(agent.stdin,), daemon=True).start()
            for frame in agent.stdout:
                for item in bridge.frames(frame):
                    bridge.send(item)
        except (BrokenPipeError, KeyboardInterrupt):
            agent.terminate()
        return agent.wait()


if __name__ == '__main__':
    sys.exit(main())
