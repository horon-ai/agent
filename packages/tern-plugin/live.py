"""Horon's extended stream -> Tern's native child, job and image events."""

import base64
import binascii
import json
import os
from pathlib import Path
import re
import stat


MAX_IMAGE = 8 * 1024 * 1024


def update(session, kind, **fields):
    return {'jsonrpc': '2.0', 'method': 'session/update',
            'params': {'sessionId': session, 'update': {'sessionUpdate': kind, **fields}}}


def chunk(session, text):
    return update(session, 'agent_message_chunk', content={'type': 'text', 'text': text})


def image(session, mime, data):
    return update(session, 'agent_message_chunk', content={'type': 'image', 'mimeType': mime, 'data': data})


def generated_files(session, output, home):
    """Only open Horon's own generated files, never a path from arbitrary text."""
    directory = home / 'generated-images'
    if not output.startswith('Generated ') or not hasattr(os, 'O_NOFOLLOW'):
        return
    try:
        folder = os.open(directory, os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY)
    except OSError:
        return
    try:
        for path, size, mime in re.findall(r'(?m)^- `(.+)` \(([0-9]{1,9}) bytes, (image/(?:png|jpeg|webp))\)$', output):
            file = Path(path)
            if file.parent != directory or not re.fullmatch(r'image-\d+(?:-\d+)?\.(png|jpe?g|webp)', file.name):
                continue
            try:
                fd = os.open(file.name, os.O_NOFOLLOW | os.O_RDONLY | os.O_NONBLOCK, dir_fd=folder)
                try:
                    info = os.fstat(fd)
                    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size != int(size)
                            or not 0 < info.st_size <= MAX_IMAGE):
                        continue
                    with os.fdopen(fd, 'rb', closefd=False) as source:
                        content = source.read(info.st_size)
                finally:
                    os.close(fd)
            except OSError:
                continue
            signature = {'image/png': b'\x89PNG\r\n\x1a\n', 'image/jpeg': b'\xff\xd8\xff', 'image/webp': b'RIFF'}
            if len(content) == int(size) and content.startswith(signature[mime]):
                if mime != 'image/webp' or content[8:12] == b'WEBP':
                    yield image(session, mime, base64.b64encode(content).decode('ascii'))
    finally:
        os.close(folder)


# These are daemon notices, not the assistant's Markdown. A user pasting the
# same text cannot start a child, end a job, or make us open a file.
PROGRESS = re.compile(r'^\*\*Background task( progress| stalled)?\*\* `([^`]+)` · `([^`]+)`(?: \(`([^`]+)`\))?(.*)$')


class Live:
    """One instance per ACP session. Child and job IDs are local to the parent."""

    def __init__(self, session, home):
        self.session = session
        self.home = home
        self.children = {}
        self.finished = {}
        self.tasks = {}
        self.images = set()
        self.generators = set()

    def spawn(self, job, label, task):
        if job not in self.children:
            child = f'{self.session}/task/{job}'
            self.children[job] = {'id': child, 'sequence': 0, 'tail': '', 'tools': {}}
            yield update(self.session, 'subagent_spawned', subagentSessionId=child,
                         name=label, task=task or label, prompt=task or label)

    def finish(self, job, state, answer=''):
        child = self.children.pop(job, None)
        if not child:
            return
        self.finished[job] = state
        if len(self.finished) > 128:
            del self.finished[next(iter(self.finished))]
        if answer and not child['tail'].rstrip().endswith(answer.rstrip()):
            prefix = child['tail'] if answer.startswith(child['tail']) else ''
            yield chunk(child['id'], answer[len(prefix):])
        yield update(self.session, 'subagent_state_update', subagentSessionId=child['id'], state=state)

    def progress(self, event):
        if event.get('from_session') != 'background_task':
            return
        channel = event.get('notification_type') or {}
        if channel.get('scope') == 'task_transcript':
            job = channel.get('tldr')
            if not job or job in self.finished:
                return
            name = event.get('from_name') or job
            yield from self.spawn(job, name, self.tasks.get(name))
            child = self.children[job]
            child['tail'] += event['message']
            yield chunk(child['id'], event['message'])
            return
        header, _, body = event['message'].partition('\n\n')
        match = PROGRESS.fullmatch(header)
        if not match:
            return
        action, job, label, tool, suffix = match.groups()
        if (tool or label) != 'task':
            if action:
                yield update(self.session, 'tool_call_update', toolCallId=f'job/{job}',
                             title=label, status='in_progress', content=[text_block(body)])
            else:
                yield update(self.session, 'tool_call_update', toolCallId=f'job/{job}', title=label,
                             status='completed' if 'completed' in suffix else 'failed', content=[text_block(body)])
            return
        if job in self.finished:
            return
        name = label.partition('task: ')[2] or label
        prompt = self.tasks.get(name, '')
        yield from self.spawn(job, name, prompt)
        child = self.children[job]
        if not action:
            preview = re.search(r'```text\n(.*?)\n```', body, re.S)
            state = 'completed' if 'completed' in suffix else 'failed' if 'failed' in suffix else 'cancelled'
            yield from self.finish(job, state, preview[1] if preview else body)
            return
        note = body[:-11] if body.endswith(' (reported)') else body
        kind, _, detail = note.partition(': ')
        if kind == 'tool':
            child['sequence'] += 1
            call = f"{child['id']}/{child['sequence']}"
            child['tools'].setdefault(detail, []).append(call)
            yield update(child['id'], 'tool_call', toolCallId=call, name=detail, title=detail, status='in_progress')
        elif kind in ('done', 'error') and child['tools'].get(detail):
            yield update(child['id'], 'tool_call_update', toolCallId=child['tools'][detail].pop(0),
                         status='completed' if kind == 'done' else 'failed')
        elif kind == 'agent':
            yield chunk(child['id'], detail + '\n\n')
        elif note == 'cancelled':
            yield from self.finish(job, 'cancelled')
        # The full blocking result follows the shortened result: / failed: notice.

    def swarm(self, members):
        for member in members:
            if member.get('report_back_to_session_id') != self.session:
                continue
            job = member['session_id']
            state = member.get('status')
            if state not in ('running', 'queued') and job not in self.children:
                continue
            yield from self.spawn(job, member.get('friendly_name') or job, member.get('task_label'))
            child = self.children[job]
            tail = member.get('output_tail') or ''
            if tail and tail != child['tail']:
                old = child['tail']
                overlap = min(len(tail), len(old))
                while overlap and not old.endswith(tail[:overlap]):
                    overlap -= 1
                child['tail'] = tail
                if overlap < len(tail):
                    yield chunk(child['id'], tail[overlap:])
            if state in ('completed', 'failed', 'stopped', 'cancelled'):
                yield from self.finish(job, 'cancelled' if state == 'stopped' else state)

    def raw(self, event):
        kind = event.get('type')
        if kind == 'notification':
            yield from self.progress(event)
        elif kind == 'swarm_status':
            yield from self.swarm(event['members'])
        elif kind == 'side_pane_images' and event.get('session_id') == self.session:
            for item in event['images']:
                if item['source']['kind'] != 'tool_result':
                    continue
                data, mime = item['data'], item['media_type']
                if mime in ('image/png', 'image/jpeg', 'image/webp', 'image/gif') and len(data) <= 4 * ((MAX_IMAGE + 2) // 3):
                    anchor = item.get('anchor') or {}
                    if anchor.get('kind') == 'tool_call' and anchor.get('id') in self.generators:
                        self.images.add(anchor['id'])
                    yield image(self.session, mime, data)
        elif kind == 'batch_progress':
            progress = event['progress']
            if progress['session_id'] == self.session:
                rows = [f"{row['state']} · {row['tool_call']['name']}" for row in progress.get('subcalls', [])]
                yield update(self.session, 'tool_call_update', toolCallId=progress['tool_call_id'],
                             title=f"Batch {progress['completed']}/{progress['total']}",
                             content=[text_block('\n'.join(rows))])
        elif kind == 'background_work' and event.get('kind') == 'terminal':
            yield from self.terminal(event)

    def terminal(self, event):
        job, call = event['task_id'], event['call_id']
        if event['state'] == 'started':
            yield update(self.session, 'tool_call_update', toolCallId=call, name='bash', status='in_progress',
                         rawInput={'command': event.get('command') or job, 'run_in_background': True},
                         _meta={'terminal_info': {'terminal_id': job, 'cwd': event.get('cwd')}})
        else:
            meta = {'terminal_exit': {'terminal_id': job, 'exit_code': event.get('exit_code'),
                                      'signal': event.get('signal')}}
            if event.get('output'):
                try:
                    tail = base64.b64decode(event['output'], validate=True).decode(errors='replace')
                    meta['terminal_output'] = {'terminal_id': job, 'data': tail}
                except binascii.Error:
                    pass
            yield update(self.session, 'tool_call_update', toolCallId=call, _meta=meta,
                         status='completed' if event['state'] == 'completed' else 'failed')

    def tool(self, event, original):
        call = event['toolCallId']
        data = event.get('rawInput') or {}
        if original == 'task' and isinstance(data, dict) and isinstance(data.get('tasks'), list):
            for index, task in enumerate(data['tasks'], 1):
                if isinstance(task, dict) and isinstance(task.get('task'), str):
                    label = task.get('name') or f"{task.get('agent') or 'default'}-{index}"
                    if isinstance(label, str):
                        self.tasks[label] = task['task']
        if original == 'generate_image':
            self.generators.add(call)
        output = (event.get('rawOutput') or {}).get('output')
        if not isinstance(output, str):
            return
        if call in self.generators and call not in self.images and event.get('status') == 'completed':
            yield from generated_files(self.session, output, self.home)
        self.generators.discard(call)
        self.images.discard(call)
        if original != 'task':
            return
        try:
            result = json.loads(output)
        except ValueError:
            return
        if not isinstance(result, dict) or not isinstance(result.get('tasks'), list):
            return
        for row in result['tasks']:
            if not isinstance(row, dict):
                continue
            job = row.get('task_id') or row.get('session_id')
            if not isinstance(job, str) or not job or job in self.finished:
                continue
            label = row.get('name') or job
            name = label[6:] if label.startswith('task: ') else label
            yield from self.spawn(job, name, self.tasks.pop(name, ''))
            if row['status'] in ('completed', 'failed', 'cancelled'):
                yield from self.finish(job, row['status'], row.get('result') or row.get('error') or '')


def text_block(text):
    return {'type': 'content', 'content': {'type': 'text', 'text': text}}
