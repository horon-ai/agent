"""Exercise the adapter on ACP messages, including replay and cross-session traffic."""

import base64
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from acp import Bridge, settings
from live import update
from usage import quota_snapshot, session_usage


class Presentation(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        self.bridge = Bridge(self.home, 'local-test')
        self.frame({'id': 1, 'result': {'sessionId': 'parent'}})

    def frame(self, message):
        return [json.loads(value) if isinstance(value, bytes) else value
                for value in self.bridge.frames(json.dumps(message).encode() + b'\n')]

    def raw(self, event_type, **data):
        return [m['params'] for m in self.frame({'method': '_horon_agent/server_event', 'params': {
            'sessionId': 'parent', 'event': {'type': event_type, **data}}})]

    def test_child_log_is_on_its_own_session_until_the_full_result(self):
        def progress(note):
            return self.raw('notification', from_session='background_task',
                            message=f'**Background task progress** `session_a` · `task: A` (`task`)\n\n{note} (reported)')
        self.frame(update('parent', 'tool_call', toolCallId='task1', name='task',
                          rawInput={'tasks': [{'name': 'A', 'task': 'read a file'}]}))
        spawned, = progress('queued')
        self.assertEqual(spawned['update']['prompt'], 'read a file')
        child = spawned['update']['subagentSessionId']
        self.assertNotEqual(child, 'parent')
        started, = progress('tool: read')
        done, = progress('done: read')
        self.assertEqual(started['sessionId'], child)
        self.assertEqual(done['update']['toolCallId'], started['update']['toolCallId'])
        self.assertEqual(done['update']['status'], 'completed')
        self.assertEqual(progress('result: shortened'), [])
        output = {'tasks': [{'name': 'task: A', 'session_id': 'session_a', 'status': 'completed', 'result': 'full answer'}]}
        _, reply, end = self.frame(update('parent', 'tool_call_update', toolCallId='task1',
                                          rawOutput={'output': json.dumps(output)}))
        self.assertEqual(reply['params']['sessionId'], child)
        self.assertEqual(reply['params']['update']['content']['text'], 'full answer')
        self.assertEqual(end['params']['update']['state'], 'completed')

    def test_child_stream_is_not_repeated_by_final_result(self):
        self.frame(update('parent', 'tool_call', toolCallId='t1', name='task'))
        header = {'from_session': 'background_task', 'from_name': 'Reader',
                  'notification_type': {'kind': 'message', 'scope': 'task_transcript', 'tldr': 'job1'}}
        start, line = self.raw('notification', **header, message='First line\n')
        self.assertEqual(line['sessionId'], start['update']['subagentSessionId'])
        self.assertEqual(line['update']['content']['text'], 'First line\n')
        output = {'tasks': [{'task_id': 'job1', 'status': 'completed', 'result': 'First line\nSecond'}]}
        _, final, end = self.frame(update('parent', 'tool_call_update', toolCallId='t1',
                                          rawOutput={'output': json.dumps(output)}))
        self.assertEqual(final['params']['update']['content']['text'], 'Second')
        self.assertEqual(end['params']['update']['state'], 'completed')

    def test_swarm_tail_and_parent_scope(self):
        def member(parent, text, status='running'):
            return self.raw('swarm_status', members=[{'session_id': 'a', 'report_back_to_session_id': parent,
                            'output_tail': text, 'status': status}])
        self.assertEqual(member('other', 'private'), [])
        start, first = member('parent', 'one two')
        self.assertEqual(first['update']['content']['text'], 'one two')
        self.assertEqual(member('parent', 'one two'), [])
        last, end = member('parent', 'two three', 'completed')
        self.assertEqual(last['update']['content']['text'], ' three')
        self.assertEqual(start['update']['subagentSessionId'], end['update']['subagentSessionId'])
        self.assertEqual(member('parent', 'two three', 'completed'), [])

    def test_live_images_exclude_user_input_and_unrelated_sessions(self):
        item = {'media_type': 'image/png', 'source': {'kind': 'tool_result'}, 'data': 'iVBORw0KGgo='}
        self.assertEqual(self.raw('side_pane_images', session_id='other', images=[item]), [])
        preview, = self.raw('side_pane_images', session_id='parent', images=[item, dict(item, source={'kind': 'user_input'})])
        self.assertEqual(preview['update']['content'], {'type': 'image', 'mimeType': 'image/png', 'data': item['data']})
        self.assertEqual(self.raw('kv_cache_request', secret='private'), [])

    def test_generated_files_require_the_matching_tool_and_never_follow_links(self):
        folder = self.home / 'generated-images'
        folder.mkdir()
        data = b'\x89PNG\r\n\x1a\n'
        path = folder / 'image-123.png'
        path.write_bytes(data)
        link = folder / 'image-124.png'
        link.symlink_to(path)
        def show(file, name='generate_image'):
            self.frame(update('parent', 'tool_call', toolCallId='img', name=name))
            output = f'Generated 1 image with test at 1x1.\n- `{file}` (8 bytes, image/png)\n'
            return self.frame(update('parent', 'tool_call_update', toolCallId='img', status='completed',
                                     rawOutput={'output': output}))[1:]
        preview, = show(path)
        self.assertEqual(base64.b64decode(preview['params']['update']['content']['data']), data)
        self.assertEqual(show(path, 'read'), [])
        self.assertEqual(show(link), [])
        self.assertEqual(show(folder / '..' / 'generated-images' / path.name), [])
        path.write_bytes(b'notapng!')
        self.assertEqual(show(path), [])

    def test_job_and_batch_progress_have_stable_card_ids(self):
        job = {'task_id': 'slow', 'call_id': 'tool-7', 'kind': 'terminal'}
        start, = self.raw('background_work', **job, state='started', command='pwd')
        end, = self.raw('background_work', **job, state='failed', exit_code=9, output='bG9n')
        self.assertEqual(start['update']['toolCallId'], end['update']['toolCallId'])
        self.assertEqual(end['update']['_meta']['terminal_exit']['exit_code'], 9)
        self.assertEqual(end['update']['_meta']['terminal_output']['data'], 'log')
        batch, = self.raw('batch_progress', progress={'session_id': 'parent', 'tool_call_id': 'bundle',
                          'completed': 1, 'total': 2, 'subcalls': [{'tool_call': {'name': 'read'}, 'state': 'running'}]})
        self.assertEqual(batch['update']['title'], 'Batch 1/2')
        self.assertIn('read', batch['update']['content'][0]['content']['text'])

    def test_cost_accumulates_but_never_invents_a_rate(self):
        cache = self.home / 'cache'
        cache.mkdir()
        prices = {'input_usd_per_mtok': 2, 'output_usd_per_mtok': 8, 'cache_read_usd_per_mtok': 1}
        (cache / 'models_dev_pricing.json').write_text(json.dumps({'providers': {'local-test': {'small': prices}}}))
        def usage(model):
            self.frame(update('parent', 'config_option_update', configOptions=[{'category': 'model', 'currentValue': model}]))
            self.raw('tokens', input=1000, output=500, cache_read_input=200)
            frame, = self.frame(update('parent', 'usage_update', used=1000, size=8000))
            return frame['params']['update'].get('cost')
        self.assertEqual(usage('small'), {'currency': 'USD', 'amount': 0.0058})
        self.assertEqual(usage('small')['amount'], 0.0116)
        self.assertIsNone(usage('unknown'))

    def test_windows_are_not_combined_or_misattributed(self):
        row = {'provider': 'codex', 'user': 'private', 'windows': [
            {'name': '5 hours', 'used': 24, 'resetsAt': '2030-01-01T12:00:00Z'}, {'name': 'Weekly', 'used': 100}]}
        snapshot = quota_snapshot([row, dict(row, provider='other'), dict(row, error='unavailable')], 'codex')
        self.assertNotIn('private', json.dumps(snapshot))
        pool, = snapshot['pools']
        self.assertEqual(pool['meters'][0]['window'], 'PT5H')
        self.assertEqual(pool['meters'][1]['status'], 'exceeded')
        self.assertEqual(len(quota_snapshot([row, row], 'codex')['pools']), 2)

    def test_group_billing_uses_only_successes_from_the_same_horon_session(self):
        records = ('session,time,provider,provider_account,status,cost_usd\n'
                   '01941f29-7c00-71bc-aa1f-60a8506bd6c5,12:05,codex,a,200,0.25\n'
                   '01941f29-7c00-71bc-aa1f-60a8506bd6c5,12:01,claude,b,200,0.50\n'
                   '01941f29-7c00-71bc-aa1f-60a8506bd6c5,12:07,other,c,429,0.50\n'
                   'someone-else,12:09,other,d,200,99.00\n')
        self.assertEqual(session_usage(records, 'session_raven_1735689600000_abc'), ('codex', 'a', 0.75))

    def test_completion_can_precede_the_task_result(self):
        start, answer, end = self.raw('notification', from_session='background_task', message=(
            '**Background task** `job1` · `task: A` (`task`) · ✓ completed · 2.3s · exit 0\n\n```text\nready\n```'))
        self.assertEqual(answer['update']['content']['text'], 'ready')
        self.assertEqual(start['update']['subagentSessionId'], end['update']['subagentSessionId'])
        self.frame(update('parent', 'tool_call', toolCallId='t', name='task'))
        output = {'tasks': [{'task_id': 'job1', 'status': 'started'}]}
        self.assertEqual(len(self.frame(update('parent', 'tool_call_update', toolCallId='t',
                                               rawOutput={'output': json.dumps(output)}))), 1)

    def test_legacy_agent_version_follows_the_executable(self):
        from acp import display_version
        info = {'name': 'horon-agent', 'version': '0.1.0'}
        with patch('subprocess.check_output', return_value='horon-agent v0.2.1-alpha.3 (abcdef01)\n'):
            display_version(info)
        self.assertEqual(info['version'], '0.2.1-alpha.3')

    def test_only_values_other_than_the_generated_ones_are_a_choice(self):
        config = self.home / 'config.toml'
        with patch.dict('os.environ', {'HORON_AGENT_TOOL_PROFILE': 'core'}):
            config.write_text('[acp]\nprofile="full"\ntool_profile="minimal"\n')
            self.assertEqual(settings(self.home)[1], {'profile': 'full', 'tool_profile': 'minimal'})
            config.write_text('[acp]\nprofile="standard"\ntool_profile="acp"\n')
            self.assertEqual(settings(self.home)[1], {'tool_profile': 'core'})

    def test_a_build_that_draws_its_own_cards_passes_through(self):
        import io
        from acp import initialize

        def handshake(meta):
            reply = {'jsonrpc': '2.0', 'id': 1, 'result': {
                'protocolVersion': 1, 'agentCapabilities': {'_meta': {'horon-agent': meta}}}}
            agent = type('Agent', (), {'stdin': io.BytesIO(), 'stdout': io.BytesIO(json.dumps(reply).encode() + b'\n')})
            request = {'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {'protocolVersion': 1}}
            with patch('sys.stdin') as stdin, patch('sys.stdout'):
                stdin.buffer.readline.return_value = json.dumps(request).encode() + b'\n'
                native = initialize(agent)
            sent = json.loads(agent.stdin.getvalue())['params']['clientCapabilities']['_meta']['horon-agent']
            self.assertEqual(sent, {'taskTranscript': True, 'nativePresentation': True})
            return native

        self.assertFalse(handshake({'profile': 'extended'}))
        self.bridge.native = handshake({'nativePresentation': True})
        card = update('parent', 'tool_call', toolCallId='t', name='task', rawInput={'tasks': [{'task': 'a'}]})
        self.assertEqual(self.frame(card), [card])
        self.assertEqual(self.raw('notification', from_session='background_task', message=(
            '**Background task** `job1` · `task: A` (`task`) · ✓ completed · 2.3s · exit 0')), [])

    def test_acp_v2_initialize_advertises_task_transcript_quota_and_auth_probe(self):
        import io
        from acp import initialize

        class FakeAgent:
            def __init__(self, replies):
                self.stdin = io.BytesIO()
                self.stdout = io.BytesIO(b''.join(json.dumps(r).encode() + b'\n' for r in replies))

        init_req = {'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
                    'params': {'protocolVersion': 2, 'info': {'name': 'tern', 'version': '1.0'}}}
        init_res = {'jsonrpc': '2.0', 'id': 1, 'result': {
            'protocolVersion': 2,
            'info': {'name': 'horon-agent', 'version': '0.1.0'},
            'capabilities': {'session': {}},
            'authMethods': [{'methodId': 'horon-agent-credentials', 'type': 'agent'}],
        }}
        auth_res = {'jsonrpc': '2.0', 'id': 'horon-ready', 'result': {}}
        agent = FakeAgent([init_res, auth_res])
        fake_in = io.BytesIO(json.dumps(init_req).encode() + b'\n')
        fake_out = io.BytesIO()
        with patch.object(sys, 'stdin', type('S', (), {'buffer': fake_in})()), \
             patch.object(sys, 'stdout', type('S', (), {'buffer': fake_out})()), \
             patch('acp.display_version'):
            initialize(agent)

        sent_to_agent = [json.loads(line) for line in agent.stdin.getvalue().splitlines()]
        self.assertTrue(sent_to_agent[0]['params']['capabilities']['_meta']['horon-agent']['taskTranscript'])
        self.assertEqual(sent_to_agent[1]['method'], 'authenticate')
        self.assertEqual(sent_to_agent[1]['params']['methodId'], 'horon-agent-credentials')

        forwarded = json.loads(fake_out.getvalue().splitlines()[-1])
        self.assertEqual(forwarded['result']['capabilities']['quota'], {})

    def test_malformed_frames_and_partial_usage_rows_do_not_crash(self):
        # Partial server_event / session/update frames pass through without raising KeyError.
        self.assertEqual(self.frame({'method': '_horon_agent/server_event', 'params': {'sessionId': 'parent'}}), [])
        self.assertEqual(len(self.frame({'method': 'session/update', 'params': {'sessionId': 'parent'}})), 1)
        self.assertEqual(len(self.frame(update('parent', 'usage_update'))), 1)
        self.assertEqual(len(self.frame(update('parent', 'tool_call'))), 1)
        # Missing/invalid fields in CSV usage and token events are skipped safely.
        bad_csv = 'session,time,provider,provider_account,status,cost_usd\nparent,,,a,200,not-a-number\n'
        self.assertEqual(session_usage(bad_csv, 'parent'), ('', 'a', 0.0))
        self.assertEqual(self.raw('tokens', input=None, output='bad'), [])
