"""Exercise the installed launcher with a real tty and the Luau entries in a small host."""

import base64
import json
import os
from pathlib import Path
import pty
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from acp import render_frame


class Cards(unittest.TestCase):
    def test_parallel_calls_and_replay(self):
        calls = {}

        def send(session, **fields):
            update = {'sessionUpdate': 'tool_call_update', 'toolCallId': 'shared', **fields}
            request = {'jsonrpc': '2.0', 'method': 'session/update',
                       'params': {'sessionId': session, 'update': update}}
            return json.loads(render_frame(json.dumps(request).encode(), calls))['params']['update']

        send('one', name='bash')
        send('two', name='agentgrep')
        command = send('one', rawInput={'command': 'false', 'intent': '실패 확인'})
        self.assertEqual(command['rawInput']['description'], '실패 확인')
        search = send('two', rawInput={'mode': 'find', 'query': '*.rs'})
        self.assertEqual((search['name'], search['rawInput']['pattern']), ('glob', '*.rs'))
        result = send('one', rawOutput={'output': 'failed\n\nExit code: 141'}, status='completed',
                      _meta={'horon-agent': {'verdict': 'failed'}})
        self.assertEqual((result['status'], result['rawOutput']['exit_code']), ('failed', 141))
        replay = {'sessionUpdate': 'tool_call', 'name': 'bash', 'status': 'completed',
                  'rawInput': {'command': 'echo', 'intent': 'print', 'description': 'saved'}}
        self.assertEqual(send('one', **replay)['rawInput']['description'], 'saved')
        printed = send('one', rawOutput={'output': 'example\n\nExit code: 1'}, status='completed')
        self.assertNotIn('exit_code', printed['rawOutput'])

    def card(self, name, args, output):
        calls = {}

        def send(event, **fields):
            update = {'sessionUpdate': event, 'toolCallId': 'card', **fields}
            frame = {'method': 'session/update', 'params': {'sessionId': 'test', 'update': update}}
            return json.loads(render_frame(json.dumps(frame).encode(), calls))['params']['update']

        start = send('tool_call', name=name, rawInput=args)
        end = send('tool_call_update', status='completed', rawOutput={'output': output},
                   content=[{'type': 'content', 'content': {'type': 'text', 'text': output}}])
        self.assertEqual(end['rawOutput']['output'], output)
        return start, end, end['content'][0]['content']['text']

    def test_read_and_directory_rows(self):
        start, _, body = self.card('read', {'offset': 6, 'limit': 2}, '    7#123a:가\n    8#----:  b\n')
        self.assertEqual((start['rawInput']['StartLine'], start['rawInput']['EndLine']), (7, 8))
        self.assertEqual(body, '7\t가\n8\t  b\n')
        _, _, body = self.card('ls', {}, '/root/\n  src/\n    a b.rs\n\n1 files, 1 directories')
        self.assertEqual(body, '- /root/\n  - src/\n    - a b.rs')

    def test_search_cards(self):
        query = {'query': 'needle'}
        header = 'query: needle\nmatches: 1 in 1 files\n\nsrc/lib.rs\n'
        start, _, body = self.card('agentgrep', query, header + '  symbols: 1 total\n    - foo\n      - @ 4 needle')
        self.assertEqual(start['rawInput']['output_mode'], 'content')
        self.assertEqual(body, 'src/lib.rs:4:needle')
        _, _, body = self.card('agentgrep', query, header + '    3 prev\n  @ 4 needle')
        self.assertEqual(body, 'src/lib.rs-3-prev\nsrc/lib.rs:4:needle')
        _, _, body = self.card('agentgrep', query, 'query: needle\nmatches: 0 in 0 files')
        self.assertEqual(body, 'No matches found')
        _, _, body = self.card('agentgrep', {'mode': 'find', 'glob': '*.rs'},
                               'query: \ntop files: 1\n\n1. a b.rs\n   role: source\n   structure:')
        self.assertEqual(body, 'a b.rs')
        _, end, _ = self.card('agentgrep', {'mode': 'locate', 'path': '/project'},
                              'locate: read\n1. lib.rs:21-27  score 0.68  matched: read\n')
        self.assertEqual(end['locations'], [{'path': '/project/lib.rs', 'line': 21}])

    def test_sources_and_unrecognized_results(self):
        text = 'Search results for: project\n\n1. **Manual**\n   https://example.org/\n   Quick start\n\n'
        _, end, body = self.card('web_search', {'query': 'project'}, text)
        self.assertEqual(end['_meta']['claudeCode']['toolResponse']['results'][1]['content'],
                         [{'title': 'Manual', 'url': 'https://example.org/'}])
        self.assertIn('Quick start', body)
        _, end, body = self.card('web_search', {}, 'provider unavailable')
        self.assertEqual((end['name'], body), ('Horon web_search', 'provider unavailable'))

    def test_answers_do_not_turn_recommendations_into_user_choices(self):
        args = {'questions': [{'question': 'Pick', 'multi': True}]}
        start, end, _ = self.card('ask', args, 'Answered 1 question(s) from the attached client.\n'
                                 '- q1: Pick -> yes\nEvery choice above was selected by the person answering.')
        self.assertTrue(start['rawInput']['questions'][0]['multiSelect'])
        self.assertEqual(end['rawInput']['answers'], {'Pick': 'yes'})
        _, end, body = self.card('ask', args, 'Resolved automatically\n- q1: Pick -> yes')
        self.assertNotIn('rawInput', end)
        self.assertIn('automatically', body)

    def test_response_usage_keeps_agent_metadata_and_native_counts(self):
        usage = {'totalTokens': 72, 'inputTokens': 60, 'outputTokens': 12}
        result = {'stopReason': 'end_turn', '_meta': {'horon-agent': {'usage': usage}}}
        frame = json.dumps({'id': 17, 'result': result}).encode()
        self.assertEqual(json.loads(render_frame(frame, {}))['result'], {**result, 'usage': usage})
        result['usage'] = {'totalTokens': 99}
        native = json.dumps({'id': 18, 'result': result}).encode()
        self.assertEqual(render_frame(native, {}), native)

    def test_tasks_and_mcp_keep_their_identity(self):
        task, _, _ = self.card('task', {'tasks': [{'name': 'review', 'agent': 'reviewer', 'task': 'Check edits'}]}, 'ok')
        self.assertEqual(task['rawInput']['subagent_type'], 'reviewer')
        self.assertEqual(task['rawInput']['prompt'], 'Check edits')
        server, _, _ = self.card('mcp_call', {'server': 'docs', 'tool': 'list'}, '[]')
        self.assertEqual(server['rawInput'], {'server': 'docs', 'tool': 'list', 'arguments': {}})

    def test_diff_attachments_and_unknown_content_survive(self):
        for item in [{'type': 'diff', 'path': '/a.rs', 'oldText': 'before', 'newText': 'after'},
                     {'type': 'content', 'content': {'type': 'image', 'data': 'YWJj', 'mimeType': 'image/png'}},
                     {'type': 'terminal', 'terminalId': 't0'}]:
            update = {'sessionUpdate': 'tool_call_update', 'toolCallId': 'c1', 'content': [item],
                      'rawOutput': {'output': 'file'}, '_meta': {'horon-agent': {'verdict': 'rejected'}}}
            frame = {'method': 'session/update', 'params': {'sessionId': 's1', 'update': update}}
            self.assertEqual(json.loads(render_frame(json.dumps(frame).encode(), {})), frame)

    def test_plan_folds_only_into_an_unambiguous_pending_todo(self):
        calls = {}

        def send(session, **update):
            frame = {'method': 'session/update', 'params': {'sessionId': session, 'update': update}}
            return json.loads(render_frame(json.dumps(frame).encode(), calls))['params']['update']

        plan = {'sessionUpdate': 'plan', 'entries': [{'content': 'verify', 'status': 'completed'}]}
        send('s', sessionUpdate='tool_call', name='todo', toolCallId='first')
        self.assertEqual(send('other', **plan), plan)
        self.assertEqual(send('s', **plan), {'sessionUpdate': 'tool_call_update', 'toolCallId': 'first',
                                            'rawInput': {'todos': plan['entries']}})
        send('s', sessionUpdate='tool_call', name='todo', toolCallId='second')
        self.assertEqual(send('s', **plan), plan)
        for key in ('first', 'second'):
            send('s', sessionUpdate='tool_call_update', toolCallId=key, rawOutput={'output': 'saved'})
        self.assertEqual(send('s', **plan), plan)

    def test_permission_and_markdown_are_transparent(self):
        for method in ['session/request_permission', 'session/update']:
            frame = json.dumps({'method': method, 'params': {'update': {
                'sessionUpdate': 'agent_message_chunk', 'content': {'text': 'tool_call'}}}}).encode()
            self.assertEqual(render_frame(frame, {}), frame)


class Plugin(unittest.TestCase):
    def test_registration_and_prompts(self):
        source = (ROOT / 'window.luau').read_text()
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / 'test.luau'
            script.write_text('''
local commands, hooks, reload = {}, {}, nil
local panes, blocks, sheet = {}, {}, ''
local tern = {
    plugin = {dir = '/path with spaces'},
    command = function(def) commands[def.id] = def.run end,
    on = function(event, fn) hooks[event] = fn end,
    timer = function(_, fn) reload = fn end,
    css = function(_, source) sheet = source end,
}
''' + source + '''
local agent = {id = 'custom', command = '/my/cli'}
local list = {agent}
local opened, submitted, message
local input = '$(touch unwanted) "quoted"'
local cx = {
    settings = {
        get = function(_, key) assert(key == 'agents.custom') return table.clone(list) end,
        set = function(_, _, value) list = value end,
    },
    session = {
        pane = function() return {cwd = '/folder with spaces'} end,
        panes = function() return panes end,
    },
    layout = {new_tab = function(_, launch) opened = launch end},
    agents = {
        start = function(_, req) submitted = req end,
        list = function() return blocks end,
    },
    toast = function(_, level) message = level end,
}
cx.prompt = function() return {next = function(_, f) f(input, nil, cx) end} end
list[2] = {id = 'horon', name = 'Horon Agent', command = 'sh', args = {'/path with spaces/acp.sh'}}
reload(cx)
assert(list[2].name == 'Horon')
list[2] = nil
hooks.window_start(cx)
hooks.window_start(cx)
assert(#list == 2 and list[1] == agent)
assert(list[2].name == 'Horon')
list[2].name = 'My Agent'
hooks.window_start(cx)
assert(list[2].name == 'My Agent')
assert(list[2].id == 'horon' and list[2].command == 'sh' and list[2].args[1] == '/path with spaces/acp.sh')
commands.ask(cx)
assert(submitted.prompt == input and submitted.command == 'tern acp horon')
assert(submitted.cwd == '/folder with spaces')
list[2] = {id = 'horon', name = 'Horon', command = '/opt/horon/bin/horon-agent', args = {'acp'}}
assert(hooks.window_start(cx) == nil and message == nil)
list[2] = {id = 'horon', name = 'Horon', command = 'C:\\\\Program Files\\\\Horon\\\\horon.exe', args = {'acp'}}
commands.chat(cx)
assert(opened.command == 'tern acp horon' and message == nil)
opened = nil
list[2] = {id = 'horon', name = 'Horon', command = 'hrn.cmd', args = {'acp'}}
commands.chat(cx)
assert(opened.command == 'tern acp horon' and message == nil)
opened = nil
list[2] = {id = 'horon', name = 'Bad Sh', command = 'sh'}
commands.chat(cx)
assert(not opened and message == 'error')
message = nil
list[2] = {id = 'horon', name = 'My Agent', command = 'unrelated', args = {'--serve'}}
commands.chat(cx)
assert(not opened and message == 'error' and list[2].command == 'unrelated')
commands.terminal(cx)
assert(opened.command == 'tern plain horon' and opened.cwd == '/folder with spaces')

-- Horon's panes wear its icon, whatever started them. No other agent does.
local function shown(line, command, state)
    panes = {{pane = 7, running = if line then {line = line, ms = 1} else nil}}
    blocks = if command then {{pane = 7, command = command, state = state or 'idle'}} else {}
    hooks.agent_state({pane = 7}, cx)
    return sheet:find("[data-pane='7']", 1, true) ~= nil
end
for _, line in {
    'horon',
    "'/Users/My Name/bin/horon' --model x",
    'TERN_TSP=0 horon',
    'HORON_MODEL=x env FOO=1 horon',
    'command horon.exe',
    'hrn.cmd',
    'tern acp horon',
    'tern.exe acp horon',
    '/opt/tern plain horon',
    'tern plain TERN_TSP=0 horon',
    'tern acp --resume horon:session_a',
    'tern acp --resume=horon:session_a',
    'tern acp --typed=horon --add-dir /tmp/work',
} do
    assert(shown(line), line)
    assert(shown(nil, line), line)
end
for _, line in {
    'vim horon',
    'TERN_TSP=0 vim horon',
    'tern acp aider',
    'tern acp aider --add-dir /Users/alpox/dev/horon',
    'tern acp claude --cwd ~/dev/horon',
    'tern acp amp --prompt "compare with horon"',
    'tern acp --typed=aider --add-dir ../horon',
    'tern acp aider --prompt "horon: note"',
    'tern plain vim ~/dev/horon',
    'tern plain omp --add-dir horon',
    'tern run horon',
    'horon-notes',
    '',
} do
    assert(not shown(line), line)
end
-- An alias in pane.running falls back to an active Horon agent block, not an exited one.
assert(shown('h', 'tern acp horon', 'working'))
assert(not shown('vim notes', 'tern acp horon', 'exited'))
-- Switching to another session keeps Horon panes from other sessions styled,
-- and focus / session_ended hooks are registered to refresh on switch.
assert(hooks.focus ~= nil and hooks.session_ended ~= nil)
panes = {{pane = 2, running = {line = 'zsh', ms = 1}}}
blocks = {{pane = 9, command = 'tern acp horon', state = 'idle'}}
hooks.focus({pane = 2}, cx)
assert(sheet:find("[data-pane='9']", 1, true) ~= nil and sheet:find("[data-pane='2']", 1, true) == nil)
assert(shown('horon') and not shown(nil, nil) and sheet == '')
''')
            subprocess.run(['luau', script], check=True, timeout=5)

    def test_icon_sheet_carries_the_icon_files(self):
        sheet = (ROOT / 'icon.css').read_text()
        for name, file in [('--horon-tile', 'tile.svg'), ('--horon-mark', 'horon.svg')]:
            encoded = sheet.split(name + ': url("data:image/svg+xml;base64,', 1)[1].split('"', 1)[0]
            self.assertEqual(base64.b64decode(encoded), (ROOT / 'icons' / file).read_bytes().strip(), file)

    def test_launcher(self):
        with tempfile.TemporaryDirectory(prefix='horon test ') as tmp:
            # External programs record the exact argv received after shell expansion.
            for name in ['tern', 'horon', 'horon-tui', 'hrn', 'horon-agent']:
                target = Path(tmp) / name
                target.write_text('#!/bin/sh\nprintf "%s\\0" "${0##*/}" "$@" > "$RESULT"\nexit 17\n')
                target.chmod(0o755)
            result = Path(tmp) / 'result'
            path = f"{ROOT}/bin:{tmp}:{ROOT}/bin"
            master, slave = pty.openpty()
            try:
                for cli in ['horon-tui', 'hrn', 'horon-agent']:
                    for args, extra, expected in [
                        (['--cwd', tmp, '--session', 's 1', '--add-dir', 'a b'], {'TERN_PANE': '7'},
                         ['tern', 'acp', 'horon', '--resume', 's 1', '--add-dir', 'a b']),
                        (['--resume', '--model', 'b'], {'TERM_PROGRAM': 'tern'},
                         ['tern', 'acp', 'horon', '--sessions', '--model', 'b']),
                        (['--gallery'], {'TERM_PROGRAM': 'tern'}, [cli, '--gallery']),
                        (['--session', 's'], {'TERM_PROGRAM': 'tern', 'TERN_TSP': '0'}, [cli, '--session', 's']),
                    ]:
                        with self.subTest(cli=cli, args=args):
                            proc = subprocess.run([cli, *args], stdin=slave, stdout=slave, timeout=3,
                                                  env=dict(PATH=path, RESULT=str(result)) | extra)
                            self.assertEqual(proc.returncode, 17)
                            self.assertEqual(result.read_bytes().split(b'\0'), [s.encode() for s in expected] + [b''])
                            result.unlink()
                for args, extra, tty, want in [
                    ([], {}, True, ['tern', 'acp', 'horon']),
                    (['--resume'], {}, True, ['tern', 'acp', 'horon', '--sessions']),
                    (['--resume', 'abc', '--model', 'a b'], {}, True,
                     ['tern', 'acp', 'horon', '--resume', 'abc', '--model', 'a b']),
                    (['--cwd=' + tmp, '--model=test-b', '--add-dir=a b', '--resume=abc'],
                     {'TERM_PROGRAM': '', 'TERN_WINDOW_PANE': '2'}, True,
                     ['tern', 'acp', 'horon', '--model', 'test-b', '--add-dir', 'a b', '--resume', 'abc']),
                    ([], {'HORON_NO_TERN': '1'}, True, ['horon']),
                    (['run', '$(exit 1)'], {}, True, ['horon', 'run', '$(exit 1)']),
                    (['acp'], {}, False, ['horon', 'acp']),
                    ([], {}, False, ['horon']),
                    ([], {'TERN_TSP': '0'}, True, ['horon']),
                    ([], {'HORON_NO_TUI': ''}, True, ['horon']),
                    (['--model', 'test', '--plan'], {}, True, ['horon', '--model', 'test', '--plan']),
                    ([], {'TMUX': 'active'}, True, ['horon']),
                    ([], {'TERM_PROGRAM': 'other'}, True, ['horon']),
                ]:
                    with self.subTest(args=args, extra=extra, tty=tty):
                        fd = slave if tty else subprocess.DEVNULL
                        proc = subprocess.run(['horon', *args], stdin=fd, stdout=fd, timeout=3,
                                              env=dict(PATH=path, RESULT=str(result), TERM_PROGRAM='tern') | extra)
                        self.assertEqual(proc.returncode, 17)
                        self.assertEqual(result.read_bytes().split(b'\0'), [s.encode() for s in want] + [b''])
                        result.unlink()
                missing = subprocess.run(['horon'], env={'PATH': str(ROOT / 'bin')},
                                         capture_output=True, timeout=3)
                self.assertEqual(missing.returncode, 127)
                self.assertIn(b'@horon-ai/horon', missing.stderr)

                # Opt-outs in Tern settings.json fall back to the underlying CLI instead of tern acp.
                for label, payload, expect_acp in [
                    ('native_surfaces_false', b'{"native_surfaces": false}', False),
                    ('auto_acp_false', b'\xef\xbb\xbf{"agents": {"auto_acp": false}}', False),
                    ('keep_tui_horon', b'{"agents": {"keep_tui": ["claude", "horon"]}}', False),
                    ('keep_tui_other', b'{"agents": {"keep_tui": ["claude"]}}', True),
                    ('malformed_json', b'{not valid json', True),
                ]:
                    with self.subTest(opt_out=label):
                        cfg_dir = Path(tmp) / f'cfg_{label}'
                        cfg_dir.mkdir()
                        (cfg_dir / 'settings.json').write_bytes(payload)
                        proc = subprocess.run(
                            ['horon'],
                            stdin=slave,
                            stdout=slave,
                            timeout=3,
                            env=dict(PATH=path, RESULT=str(result), TERM_PROGRAM='tern', TERN_CONFIG_DIR=str(cfg_dir)),
                        )
                        self.assertEqual(proc.returncode, 17)
                        want = ['tern', 'acp', 'horon'] if expect_acp else ['horon']
                        self.assertEqual(result.read_bytes().split(b'\0'), [s.encode() for s in want] + [b''])
                        result.unlink()

                # Exercise the POSIX fallback path (when python3 is absent) directly.
                launch_text = (ROOT / 'launch.sh').read_text(encoding='utf-8')
                no_py_script = launch_text.replace(
                    'py=$(command -v python3 2>/dev/null || true)\n    if [ -z "$py" ] && [ -x /usr/bin/python3 ]; then\n        py=/usr/bin/python3\n    fi',
                    'py=',
                )
                self.assertNotEqual(no_py_script, launch_text)
                no_py_path = Path(tmp) / 'launch_no_py.sh'
                no_py_path.write_text(no_py_script, encoding='utf-8')
                os.chmod(no_py_path, 0o755)
                for label, payload, expect_acp in [
                    ('nopy_native_surfaces_false', b'{"native_surfaces": false}', False),
                    ('nopy_auto_acp_false', b'{\n  "agents": {\n    "auto_acp": false\n  }\n}', False),
                    ('nopy_keep_tui_horon', b'{"agents": {"keep_tui": ["claude", "horon"]}}', False),
                    ('nopy_keep_tui_other', b'{"agents": {"keep_tui": ["claude"]}}', True),
                ]:
                    with self.subTest(opt_out=label):
                        cfg_dir = Path(tmp) / f'cfg_{label}'
                        cfg_dir.mkdir()
                        (cfg_dir / 'settings.json').write_bytes(payload)
                        proc = subprocess.run(
                            ['/bin/sh', str(no_py_path), str(ROOT / 'bin' / 'horon')],
                            stdin=slave,
                            stdout=slave,
                            timeout=3,
                            env=dict(PATH=path, RESULT=str(result), TERM_PROGRAM='tern', TERN_CONFIG_DIR=str(cfg_dir)),
                        )
                        self.assertEqual(proc.returncode, 17)
                        want = ['tern', 'acp', 'horon'] if expect_acp else ['horon']
                        self.assertEqual(result.read_bytes().split(b'\0'), [s.encode() for s in want] + [b''])
                        result.unlink()
            finally:
                os.close(master)
                os.close(slave)

    def test_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = {k: v for k, v in os.environ.items() if not k.startswith('TERN_')}
            env.update(TERN_CONFIG_DIR=tmp, TERN_DAEMON_SOCKET=tmp + '/test.sock')
            subprocess.run(['tern', 'plugin', 'install', ROOT], env=env, check=True, timeout=10)
            catalog = subprocess.check_output(['tern', 'plugin', 'list', '--json'], env=env, timeout=5)
            self.assertTrue(any(p['id'] == 'horon' and p['name'] == 'Horon' for p in json.loads(catalog)['plugins']))
            self.assertTrue(os.access(Path(tmp) / 'plugins/horon/bin/horon', os.X_OK))
