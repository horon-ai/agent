"""Exercise the installed launcher with a real tty and the Luau entries in a small host."""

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
local commands, hooks = {}, {}
local tern = {
    plugin = {dir = '/path with spaces'},
    command = function(def) commands[def.id] = def.run end,
    on = function(event, fn) hooks[event] = fn end,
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
    session = {pane = function() return {cwd = '/folder with spaces'} end},
    layout = {new_tab = function(_, launch) opened = launch end},
    agents = {start = function(_, req) submitted = req end},
    toast = function(_, level) message = level end,
}
cx.prompt = function() return {next = function(_, f) f(input, nil, cx) end} end
hooks.window_start(cx)
hooks.window_start(cx)
assert(#list == 2 and list[1] == agent)
assert(list[2].id == 'horon' and list[2].command == 'sh' and list[2].args[1] == '/path with spaces/acp.sh')
commands.ask(cx)
assert(submitted.prompt == input and submitted.command == 'tern acp horon')
assert(submitted.cwd == '/folder with spaces')
list[2].command = 'unrelated'
commands.chat(cx)
assert(not opened and message == 'error' and list[2].command == 'unrelated')
commands.terminal(cx)
assert(opened.command == 'tern plain horon' and opened.cwd == '/folder with spaces')
''')
            subprocess.run(['luau', script], check=True, timeout=5)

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
            finally:
                os.close(master)
                os.close(slave)

    def test_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = {k: v for k, v in os.environ.items() if not k.startswith('TERN_')}
            env.update(TERN_CONFIG_DIR=tmp, TERN_DAEMON_SOCKET=tmp + '/test.sock')
            subprocess.run(['tern', 'plugin', 'install', ROOT], env=env, check=True, timeout=10)
            catalog = subprocess.check_output(['tern', 'plugin', 'list', '--json'], env=env, timeout=5)
            self.assertIn('Horon Agent', json.dumps(json.loads(catalog)))
            self.assertTrue(os.access(Path(tmp) / 'plugins/horon/bin/horon', os.X_OK))
