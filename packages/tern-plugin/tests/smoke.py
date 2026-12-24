"""Run only in the disposable Tern window created here, with no account or network provider."""

import json
import os
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]


class Provider(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages = request['messages']
        prompt = next((str(m['content']) for m in reversed(messages) if m['role'] == 'user'
                       and '-test' in str(m['content'])), '')
        if 'wait-test' in prompt:
            self.server.waiting.set()
            self.server.release.wait(30)
            return  # The interrupted client has already disconnected.
        if 'fault-test' in prompt:
            self.send_response(400)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(b'{"error":{"message":"provider-rejected"}}')
            return
        name = 'allowed.txt' if 'allow-test' in prompt else 'denied.txt'
        call = ('allow-test' in prompt or 'deny-test' in prompt) and messages[-1]['role'] != 'tool'
        cases = {
            'cards-test': [('read', {'file_path': 'sample.rs', 'start_line': 2, 'end_line': 3}),
                           ('agentgrep', {'query': 'example_token', 'path': 'sample.rs'})],
            'edit-test': [('edit', {'file_path': 'sample.rs', 'old_string': 'fn example_token() {}',
                                    'new_string': 'fn renamed_token() {}'})],
            'plan-test': [('todo', {'todos': [{'id': 'x', 'content': 'Check native cards', 'status': 'in_progress',
                                              'priority': 'high', 'confidence': 'validated'}]})],
        }
        tools = next((items for key, items in cases.items() if key in prompt), None)
        if tools and messages[-1]['role'] != 'tool':
            call = True
            delta = {'role': 'assistant', 'tool_calls': [
                {'index': index, 'id': 'call_' + tool, 'type': 'function',
                 'function': {'name': tool, 'arguments': json.dumps(args)}}
                for index, (tool, args) in enumerate(tools)]}
        elif call:
            args = {'command': 'printf verified > ' + name + ' && printf card-output',
                    'intent': 'Verify shell output'}
            delta = {'role': 'assistant', 'tool_calls': [{'index': 0, 'id': 'call_' + name,
                     'type': 'function', 'function': {'name': 'bash', 'arguments': json.dumps(args)}}]}
        else:
            label = next((key for key in ('allow', 'deny', 'after', 'terminal', 'ask', 'cards', 'edit', 'plan')
                          if key + '-test' in prompt), 'verified')
            delta = {'role': 'assistant', 'content': label + '-reply ' + request['model']}
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for data, finish in [(delta, None), ({}, 'tool_calls' if call else 'stop')]:
            frame = {'id': 'chatcmpl-test', 'model': request['model'], 'object': 'chat.completion.chunk',
                     'choices': [{'index': 0, 'delta': data, 'finish_reason': finish}]}
            if finish:
                frame['usage'] = {'prompt_tokens': 60, 'completion_tokens': 12, 'total_tokens': 72}
            self.wfile.write(('data: ' + json.dumps(frame) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')


@contextmanager
def isolated(root):
    env = {k: v for k, v in os.environ.items() if not k.startswith(('TERN_', 'HORON_', 'STENCIL_'))}
    env.update(HOME=str(root), TERN_CONFIG_DIR=str(root / 'tern'), TERN_DAEMON_SOCKET=str(root / 'd'),
               HORON_HOME=str(root / '.horon'), HORON_AGENT_RUNTIME_DIR=str(root / 'run'),
               STENCIL_LOG_DIR=str(root / 'logs'), SHELL='/bin/zsh')
    # Tern skips integration for a first-run zsh with no startup file.
    (root / '.zshrc').touch()
    env['ZDOTDIR'] = str(root)
    exports = {key: env[key] for key in ('HORON_HOME', 'HORON_AGENT_RUNTIME_DIR', 'HOME')}
    binds = {str(Path(shutil.which(cmd)).parent) for cmd in ('horon', 'python3')}
    (root / '.zshenv').write_text('export PATH=' + shlex.quote(':'.join(sorted(binds))) + ':$PATH\n'
                                  + ''.join(f'export {k}={shlex.quote(v)}\n' for k, v in exports.items()))
    for folder in ['tern', '.horon', 'run']:
        (root / folder).mkdir(mode=0o700)
    installed = Path(shutil.which('horon-agent')).resolve().parent
    active = root / '.horon/builds/current'
    active.mkdir(parents=True)
    for binary in ('horon-agent', 'horon-tui'):
        (active / binary).symlink_to((installed / binary).resolve(strict=True))
    with ThreadingHTTPServer(('127.0.0.1', 0), Provider) as server:
        server.waiting = threading.Event()
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        (root / '.horon/config.toml').write_text(f'''[provider]
default_provider = "local-test"
[providers.local-test]
type = "openai-compatible"
base_url = "http://127.0.0.1:{server.server_port}/v1"
auth = "none"
default_model = "test-a"
[[providers.local-test.models]]
id = "test-a"
[[providers.local-test.models]]
id = "test-b"
[tools]
approval_mode = "write"
''')
        try:
            yield env, server
        finally:
            server.release.set()
            server.shutdown()
            subprocess.run(['horon', 'server', 'stop', '--force'], cwd=root, env=env, timeout=10)


def smoke(root, env, server):
    def run(*args, check=True):
        result = subprocess.run(args, env=env, cwd=root, text=True, stdout=subprocess.PIPE, timeout=25)
        if check and result.returncode:
            raise RuntimeError(f'{args}: {result.stdout}')
        return result.stdout

    def ctl(*args):
        return run('tern', 'ctl', '--control', socket, *args)

    def until(probe, description):
        deadline = time.monotonic() + 12
        while not (result := probe()):
            if time.monotonic() > deadline:
                raise AssertionError(f'{description} missing: {capture()[-650:]}')
            time.sleep(.15)
        return result

    def capture():
        return run('tern', 'capture', '@focused', '--surfaces')

    def expect(text):
        until(lambda: text in capture(), text)
        print('visible:', text, flush=True)

    def choose(text, tool='bash'):
        # Tern numbers choices in display order. Guard the label before sending a key.
        choices = ['Reject', f'Always reject {tool}', f'Always allow {tool}', 'Allow once']
        def visible_choices():
            tree = ctl('tree')
            return tree if all(label in tree for label in choices) else None

        tree = until(visible_choices, text)
        assert sorted(choices, key=tree.index) == choices
        run('tern', 'send', '@focused', 'keys', str(choices.index(text) + 1))

    def send(text):
        run('tern', 'send', '@focused', 'text', text)
        run('tern', 'send', '@focused', 'keys', 'Enter')

    socket = str(root / 'ctrl')
    run('tern', 'plugin', 'install', str(ROOT))
    window = subprocess.Popen(['tern', '--control', socket, str(root)], env=env, cwd=root)
    try:
        deadline = time.monotonic() + 12
        while not Path(socket).exists():
            if window.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('Tern control socket unavailable')
            time.sleep(.05)
        # Dismiss the optional account and permissions tours without signing in.
        until(lambda: 'tn-signin' in ctl('tree') or (root / 'tern/settings.json').exists(), 'startup')
        ctl('key', 'Escape')
        ctl('key', 'Escape')
        print(run('tern', 'plugin', 'list'))
        settings_file = root / 'tern/settings.json'
        until(settings_file.exists, 'settings')
        settings = json.loads(settings_file.read_text())
        assert any(a['id'] == 'horon' for a in settings['agents']['custom'])
        assert settings.get('agent_command', 'omp') == 'omp'
        pane = run('tern', 'new', 'tab', '--cwd', str(root)).strip()
        run('tern', 'focus', pane)
        run('tern', 'wait', pane, '--until', 'prompt', '--timeout', '6')
        send('command -v horon > launch-path')
        until((root / 'launch-path').exists, 'launcher')
        path = (root / 'launch-path').read_text().strip()
        print('new shell:', path)
        assert path.endswith('/plugins/horon/bin/horon')
        send('horon run one-shot > result && echo run-complete')
        until(lambda: (root / 'result').exists() and 'verified-reply' in (root / 'result').read_text(), 'run')
        print('one-shot: verified-reply')
        # Exercise the built binary without going through the PATH launchers.
        if binary := os.environ.get('HORON_TEST_TUI'):
            send(shlex.quote(str(Path(binary).resolve(strict=True))) + ' --cwd ' + shlex.quote(str(root)))
            expect('Horon Agent')
            send('direct-test')
            expect('verified-reply test-a')
            run('tern', 'close', pane)
            pane = run('tern', 'new', 'tab', '--cwd', str(root)).strip()
            run('tern', 'focus', pane)
            run('tern', 'wait', pane, '--until', 'prompt', '--timeout', '6')
        send('horon-tui --model test-b')
        until(lambda: '"test-b"' in ctl('tree') and 'Horon Agent' in capture(), 'model')
        print('welcome:', capture()[-350:], flush=True)
        send('allow-test')
        expect('allowed.txt')
        assert not (root / 'allowed.txt').exists()
        choose('Allow once')
        expect('allow-reply test-b')
        until(lambda: 'Verify shell output' in ctl('tree'), 'shell card description')
        until(lambda: 'card-output' in capture().splitlines(), 'shell command output')
        print('card title: Verify shell output', flush=True)
        print('tool:', capture()[-650:], flush=True)
        assert (root / 'allowed.txt').read_text() == 'verified'
        print('approved: verified')
        send('deny-test')
        expect('denied.txt')
        choose('Reject')
        expect('deny-reply test-b')
        assert not (root / 'denied.txt').exists()
        print('denied: no file')
        (root / 'sample.rs').write_text('// header\nfn example_token() {}\n// end\n')
        send('cards-test')
        expect('cards-reply test-b')
        until(lambda: capture().splitlines().count('fn example_token() {}') == 2, 'read and grep rows')
        until(lambda: '144' in capture().split('cards-reply test-b')[-1], 'reported token count')
        print('file and search:', capture()[-350:], flush=True)
        send('edit-test')
        choose('Allow once', 'edit')
        expect('edit-reply test-b')
        assert 'fn renamed_token() {}' in (root / 'sample.rs').read_text()
        send('plan-test')
        expect('plan-reply test-b')
        until(lambda: 'Check native cards' in ctl('tree'), 'todo item')
        print('edited sample.rs and rendered checklist', flush=True)
        send('wait-test')
        assert server.waiting.wait(8)
        run('tern', 'send', pane, 'keys', 'Escape')
        until(lambda: '중단됨' in capture() or 'interrupted' in capture().lower()
              or 'cancelled' in capture().lower(), 'cancelled turn')
        send('after-test')
        expect('after-reply test-b')
        server.release.set()
        send('fault-test')
        expect('provider-rejected')
        run('tern', 'close', pane)
        ctl('plugins', 'run', 'plugin.horon.continue')
        expect('allow-test')
        ctl('plugins', 'run', 'plugin.horon.terminal')
        expect('test-a')
        send('terminal-test')
        expect('terminal-reply test-a')
        ctl('plugins', 'run', 'plugin.horon.ask')
        ctl('type', '"ask-test"')
        ctl('key', 'Enter')
        expect('ask-reply test-a')
    finally:
        if Path(socket).exists():
            run('tern', 'ctl', '--control', socket, 'quit', check=False)
        try:
            window.wait(timeout=5)
        except subprocess.TimeoutExpired:
            window.terminate()
            window.wait(timeout=5)
        run('tern', 'daemon', 'stop', '--socket', env['TERN_DAEMON_SOCKET'], check=False)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp:
        folder = Path(tmp).resolve()
        with isolated(folder) as (environment, provider):
            smoke(folder, environment, provider)
