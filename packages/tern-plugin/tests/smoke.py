"""Run only in the disposable Tern window created here, with no account or network provider."""

import json
import os
import re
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
        if self.path == '/v1/images/generations':
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps({'data': [{'b64_json': self.server.picture}]}).encode())
            return
        messages = request['messages']
        asked = next((i for i in reversed(range(len(messages))) if messages[i]['role'] == 'user'
                      and '-test' in str(messages[i]['content'])), None)
        prompt = '' if asked is None else str(messages[asked]['content'])
        # News of a finished child can follow the result, so the last message does not tell.
        answered = asked is not None and any(m['role'] == 'tool' for m in messages[asked:])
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
        call = ('allow-test' in prompt or 'deny-test' in prompt) and not answered
        cases = {
            'child-test': [('task', {'blocking': True, 'tasks': [{'name': 'Reader', 'task': 'inspect sample.rs'}]})],
            'crew-test': [('task', {'tasks': [{'name': 'Scout', 'task': 'scout-test'},
                                              {'name': 'Lost', 'task': 'fault-test'}]})],
            'scout-test': [('read', {'file_path': 'sample.rs'})],
            'image-test': [('generate_image', {'prompt': 'blue square'})],
            'cards-test': [('read', {'file_path': 'sample.rs', 'start_line': 2, 'end_line': 3}),
                           ('agentgrep', {'query': 'example_token', 'path': 'sample.rs'})],
            'edit-test': [('edit', {'file_path': 'sample.rs', 'old_string': 'fn example_token() {}',
                                    'new_string': 'fn renamed_token() {}'})],
            'plan-test': [('todo', {'todos': [{'id': 'x', 'content': 'Check native cards', 'status': 'in_progress',
                                              'priority': 'high', 'confidence': 'validated'}]})],
        }
        tools = next((items for key, items in cases.items() if key in prompt), None)
        if tools and not answered:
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
        elif 'skill-test' in prompt and 'skill://demo-review' in prompt:
            delta = {'role': 'assistant', 'content': 'skill-reply ' + request['model']}
        else:
            label = next((key for key in ('allow', 'deny', 'after', 'terminal', 'ask', 'cards', 'edit', 'plan', 'child', 'crew', 'scout', 'image')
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
    agent_path = os.environ.get('HORON_TEST_AGENT') or shutil.which('horon-agent')
    if not agent_path:
        raise FileNotFoundError('horon-agent binary not found (set HORON_TEST_AGENT or install on PATH)')
    candidate_agent = Path(agent_path).resolve(strict=True)
    tui_env = os.environ.get('HORON_TEST_TUI')
    if tui_env:
        candidate_tui = Path(tui_env).resolve(strict=True)
    elif (sibling_tui := candidate_agent.parent / 'horon-tui').is_file():
        candidate_tui = sibling_tui.resolve(strict=True)
    else:
        tui_path = shutil.which('horon-tui')
        if not tui_path:
            raise FileNotFoundError('horon-tui binary not found (set HORON_TEST_TUI or install beside horon-agent)')
        candidate_tui = Path(tui_path).resolve(strict=True)

    stage_bin = root / 'bin'
    stage_bin.mkdir(mode=0o700)
    (stage_bin / 'horon').symlink_to(candidate_agent)
    (stage_bin / 'horon-agent').symlink_to(candidate_agent)
    (stage_bin / 'horon-tui').symlink_to(candidate_tui)

    env = {k: v for k, v in os.environ.items() if not k.startswith(('TERN_', 'HORON_', 'STENCIL_'))}
    env['PATH'] = f"{stage_bin}:{env['PATH']}" if env.get('PATH') else str(stage_bin)
    env.update(HOME=str(root), TERN_CONFIG_DIR=str(root / 'tern'), TERN_DAEMON_SOCKET=str(root / 'd'),
               HORON_HOME=str(root / '.horon'), HORON_AGENT_RUNTIME_DIR=str(root / 'run'),
               STENCIL_LOG_DIR=str(root / 'logs'), SHELL='/bin/zsh')
    # Tern skips integration for a first-run zsh with no startup file.
    (root / '.zshrc').touch()
    env['ZDOTDIR'] = str(root)
    exports = {key: env[key] for key in ('HORON_HOME', 'HORON_AGENT_RUNTIME_DIR', 'HOME')}
    other_binds = sorted({
        str(Path(found).parent)
        for cmd in ('tern', 'horon', 'python3')
        if (found := shutil.which(cmd)) and str(Path(found).parent) != str(stage_bin)
    })
    zsh_path = ':'.join([str(stage_bin), *other_binds])
    (root / '.zshenv').write_text('export PATH=' + shlex.quote(zsh_path) + ':$PATH\n'
                                  + ''.join(f'export {k}={shlex.quote(v)}\n' for k, v in exports.items()))
    for folder in ['tern', '.horon', 'run']:
        (root / folder).mkdir(mode=0o700)
    active = root / '.horon/builds/current'
    active.mkdir(parents=True)
    (active / 'horon-agent').symlink_to(candidate_agent)
    (active / 'horon-tui').symlink_to(candidate_tui)
    with ThreadingHTTPServer(('127.0.0.1', 0), Provider) as server:
        # A deterministic PNG served only by this loopback provider.
        import base64
        import struct
        import zlib
        def section(tag, body):
            return struct.pack('>I', len(body)) + tag + body + struct.pack('>I', zlib.crc32(tag + body))
        png = (b'\x89PNG\r\n\x1a\n' + section(b'IHDR', struct.pack('>IIBBBBB', 96, 96, 8, 2, 0, 0, 0))
               + section(b'IDAT', zlib.compress((b'\0' + b'\x20\x80\xf0' * 96) * 96)) + section(b'IEND', b''))
        server.picture = base64.b64encode(png).decode()
        (root / '.horon/cache').mkdir()
        (root / '.horon/cache/models_dev_pricing.json').write_text(json.dumps({'providers': {
            'local-test': {'test-b': {'input_usd_per_mtok': 100, 'output_usd_per_mtok': 500}}}}))
        server.waiting = threading.Event()
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        (root / '.horon/skills/demo-review').mkdir(parents=True)
        (root / '.horon/skills/demo-review/SKILL.md').write_text(
            '---\nname: demo-review\ndescription: Review a demo\n---\nReview it.\n')
        (root / '.horon/config.toml').write_text(f'''[provider]
default_provider = "local-test"
[providers.local-test]
type = "openai-compatible"
base_url = "http://127.0.0.1:{server.server_port}/v1"
auth = "none"
default_model = "test-a"
roles.image = "test-image"
[[providers.local-test.models]]
id = "test-a"
[[providers.local-test.models]]
id = "test-b"
[model_presets.astra-high]
model = "test-b"
effort = "high"
[model_presets.astra-xhigh]
model = "test-b"
effort = "xhigh"
[acp]
profile = "standard"
tool_profile = "acp"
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

    def open_pane():
        created = run('tern', 'new', 'tab', '--cwd', str(root)).strip()
        run('tern', 'focus', created)
        run('tern', 'wait', created, '--until', 'prompt', '--timeout', '6')
        return created

    staged_agent = (root / 'bin' / 'horon-agent').resolve(strict=True)
    staged_tui = (root / 'bin' / 'horon-tui').resolve(strict=True)
    resolved_horon = Path(shutil.which('horon', path=env['PATH'])).resolve(strict=True)
    assert resolved_horon == staged_agent, f'expected staged horon {staged_agent}, got {resolved_horon}'
    horon_version = run('horon', '--version').strip()
    assert 'horon' in horon_version.lower(), f'unexpected horon --version: {horon_version!r}'
    print(f'staged binaries: agent={staged_agent} tui={staged_tui} version={horon_version}', flush=True)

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
        assert any(a['id'] == 'horon' and a['name'] == 'Horon' for a in settings['agents']['custom'])
        assert settings.get('agent_command', 'omp') == 'omp'
        pane = open_pane()
        send('command -v horon > launch-path')
        path = until(lambda: (root / 'launch-path').exists() and (root / 'launch-path').read_text().strip(), 'launcher')
        print('new shell:', path)
        assert path.endswith('/plugins/horon/bin/horon')
        send('horon run one-shot > result && echo run-complete')
        until(lambda: (root / 'result').exists() and 'verified-reply' in (root / 'result').read_text(), 'run')
        print('one-shot: verified-reply')
        # Exercise the built binary without going through the PATH launchers.
        if binary := os.environ.get('HORON_TEST_TUI'):
            send(shlex.quote(str(Path(binary).resolve(strict=True))) + ' --cwd ' + shlex.quote(str(root)))
            expect('Horon')
            send('direct-test')
            expect('verified-reply test-a')
            run('tern', 'close', pane)
            pane = open_pane()
        def walk_nodes(nodes):
            for node in nodes:
                yield node
                yield from walk_nodes(node.get('children', ()))

        def surface_with_config(model=None, effort=None):
            text = capture()
            if 'Horon' not in text.splitlines():
                return None
            tree_raw = ctl('tree')
            if model and f'"{model}"' not in tree_raw:
                return None
            tree_data = json.loads(tree_raw)
            effort_titles = [
                node.get('title', '')
                for node in walk_nodes(tree_data.get('tree', ()))
                if 'sf-effort' in node.get('class', '').split()
            ]
            if effort and not any(re.search(rf'\b{re.escape(effort)}\b', title, re.I) for title in effort_titles):
                return None
            return text, tree_raw, effort_titles

        # Check 1: the space-separated preset must open native chat and apply both options.
        send('horon --model-preset astra-xhigh')
        check1_surface, _, check1_efforts = until(
            lambda: surface_with_config(model='test-b', effort='xhigh'),
            'horon --model-preset astra-xhigh native ACP chat with test-b and xhigh',
        )
        print(f'check1[horon --model-preset astra-xhigh] model=test-b effort={check1_efforts!r} surface={check1_surface.strip()!r}', flush=True)
        send('/modelpreset list')
        def check1_preset_probe():
            text = capture()
            if '/modelpreset list' not in text:
                return None
            after = text.split('/modelpreset list', 1)[1]
            return after if 'astra-xhigh' in after else None

        check1_preset = until(
            check1_preset_probe,
            '/modelpreset list response showing active astra-xhigh',
        )
        print('check1[/modelpreset list] response:', check1_preset.strip(), flush=True)
        send('preset-test')
        expect('verified-reply test-b')
        print('check1[preset-test] surface:', capture()[-450:], flush=True)
        run('tern', 'close', pane)
        pane = open_pane()
        # Check 2: horon --model-preset astra-high --unknown-flag=1 keeps native ACP chat and renders notice.
        send('horon --model-preset astra-high --unknown-flag=1')
        def check2_probe():
            state = surface_with_config(model='test-b', effort='high')
            if state is None:
                return None
            text, tree_raw, efforts = state
            _, sep, after_welcome = text.partition('\nHoron\n')
            if sep and '--unknown-flag=1' in after_welcome:
                return after_welcome, None, efforts
            tree_data = json.loads(tree_raw)
            for node in walk_nodes(tree_data.get('tree', ())):
                classes = set(node.get('class', '').split())
                if classes & {'sf-caption', 'sf-caption-title', 'tt', 'nm'}:
                    continue
                for field in (node.get('text', ''), node.get('title', '')):
                    if '--unknown-flag=1' in field and 'horon --model-preset' not in field:
                        return after_welcome, field, efforts
            return None

        check2_surface, check2_notice_node, check2_efforts = until(
            check2_probe,
            'horon --model-preset astra-high --unknown-flag=1 native ACP chat and explicit notice',
        )
        print(
            f'check2[unknown-flag] model=test-b effort={check2_efforts!r} notice_node={check2_notice_node!r} '
            f'surface:\n{check2_surface[-550:]}',
            flush=True,
        )
        run('tern', 'close', pane)
        pane = open_pane()
        # Check 3: direct horon-tui --model-preset=astra-high bypasses launch.sh and hits mod.rs directly.
        send(shlex.quote(str(root / 'bin' / 'horon-tui')) + ' --model-preset=astra-high')
        check3_surface, _, check3_efforts = until(
            lambda: surface_with_config(model='test-b', effort='high'),
            'horon-tui --model-preset=astra-high native ACP chat with test-b and high',
        )
        print(f'check3[horon-tui --model-preset=astra-high] model=test-b effort={check3_efforts!r} surface={check3_surface.strip()!r}', flush=True)
        run('tern', 'close', pane)
        pane = open_pane()
        send('horon-tui --model test-b')
        until(lambda: '"test-b"' in ctl('tree') and 'Horon' in capture().splitlines(), 'model')
        version = run('horon', '--version').split()[1].lstrip('v')
        until(lambda: version in capture().splitlines(), 'running Horon version')
        print('welcome:', capture()[-350:], flush=True)
        # The whole catalog is listed, with values and a glyph Tern draws as an icon.
        def rows():
            tree = json.loads(ctl('tree', '.sf-overlay .sf-item'))
            return [node['text'] for node in tree.get('nodes', [])]

        def menu(text, *names):
            run('tern', 'send', pane, 'text', text)
            until(lambda: all(any(row.startswith(name) for row in rows()) for name in names), text + ' menu')

        menu('/', 'commands', 'switch', 'effort', 'plan')
        assert '.sf-t-icon' in ctl('boxes', '.sf-overlay .sf-item-detail .sf-t-icon')
        menu('switch', 'switch test-a', 'switch test-b')
        run('tern', 'send', pane, 'text', ' test-a')
        run('tern', 'send', pane, 'keys', 'Enter')
        expect('Switched model to')
        menu('/effort', *('effort ' + level for level in ('none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max')))
        run('tern', 'send', pane, 'keys', 'Enter')
        until(lambda: '"minimal"' in ctl('tree') and '"xhigh"' in ctl('tree'), 'effort picker')
        run('tern', 'send', pane, 'keys', 'Escape')
        send('/switch test-b')
        until(lambda: capture().count('Switched model to') == 2, 'model restored')
        # Skills complete by address, and /skills offers all of them in a form.
        menu('/skill:', 'skill:demo-review')
        for _ in '/skill:':
            run('tern', 'send', pane, 'keys', 'Backspace')
        # Tern closes the menu at a space, so second values show under the name.
        menu('/irc', 'irc policy ask', 'irc policy deny')
        for _ in '/irc':
            run('tern', 'send', pane, 'keys', 'Backspace')
        send('/skills')
        until(lambda: '"demo-review"' in ctl('tree'), 'skill picker')
        run('tern', 'send', pane, 'keys', 'Escape')
        send('/skill:demo-review skill-test')
        expect('skill-reply test-b')
        print('slash menu: commands, values, skills and pickers', flush=True)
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
        until(lambda: '$0.02' in capture().split('cards-reply test-b')[-1], 'priced turn')
        print('file and search:', capture()[-350:], flush=True)
        send('edit-test')
        choose('Allow once', 'edit')
        expect('edit-reply test-b')
        assert 'fn renamed_token() {}' in (root / 'sample.rs').read_text()
        send('plan-test')
        expect('plan-reply test-b')
        until(lambda: 'Check native cards' in ctl('tree'), 'todo item')
        print('edited sample.rs and rendered checklist', flush=True)
        send('child-test')
        choose('Allow once', 'task')
        expect('child-reply test-b')
        until(lambda: 'sf-tray-card' in ctl('tree') and 'Reader' in ctl('tree'), 'child session')
        send('/agents')
        until(lambda: 'inspect sample.rs' in ctl('tree'), 'roster')
        ctl('key', 'Enter')
        until(lambda: 'inspect sample.rs' in capture() and 'verified-reply test-b' in capture(), 'child answer')
        ctl('key', 'Escape')
        expect('child-reply test-b')
        send('crew-test')
        choose('Allow once', 'task')
        expect('Scout finished')
        expect('scout-reply test-b')
        expect('Lost failed')
        until(lambda: capture().count('crew-reply test-b') > 1, 'answer to the finished children')
        send('image-test')
        choose('Allow once', 'generate_image')
        expect('image-reply test-b')
        until(lambda: 'sf-image' in ctl('tree'), 'image preview')
        print('child and image rendered', flush=True)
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
