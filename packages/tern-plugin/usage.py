"""Account windows and metered USD cost for Tern's existing usage controls."""

import csv
import hashlib
import io
import json
import math
import os
import shutil
import subprocess
import threading
import time
import uuid


def session_header(session):
    """Match the UUID sent by provider-openai/src/chat/session_uuid.rs."""
    try:
        if len(session) == 36:
            return str(uuid.UUID(session))
    except ValueError:
        pass
    raw = bytearray(hashlib.sha256(session.encode()).digest()[:16])
    parts = session.rsplit('_', 2)
    if len(parts) == 3 and parts[0].startswith('session_') and parts[1].isdigit() and len(parts[1]) <= 15:
        millis = int(parts[1])
        if millis < 1 << 48:
            raw[:6] = millis.to_bytes(6, 'big')
    raw[6] = (raw[6] & 15) | 112
    raw[8] = (raw[8] & 63) | 128
    return str(uuid.UUID(bytes=bytes(raw)))


def session_usage(csv_text, session):
    """Never borrow the most recently used account from another application."""
    ids = (session, session_header(session))
    latest, provider, account = '', '', ''
    cost = 0.0
    for row in csv.DictReader(io.StringIO(csv_text)):
        if row.get('session') not in ids or row.get('status') != '200':
            continue
        row_time = row.get('time') or ''
        if row_time >= latest:
            latest, provider, account = row_time, row.get('provider') or '', row.get('provider_account')
        if row.get('cost_usd'):
            try:
                value = float(row['cost_usd'])
            except (TypeError, ValueError):
                continue
            if number(value):
                cost += value
    return provider, account, cost


def number(value):
    return type(value) in (float, int) and 0 <= value < 1e18


def quota_snapshot(accounts, provider):
    """Keep accounts separate. Never publish logins, keys or raw vendor errors."""
    pools = []
    windows = {'5 hours': 'PT5H', 'weekly': 'P7D', '7 days': 'P7D', '1 day': 'P1D',
               '30 days': 'P30D', 'month': 'P1M'}
    for row in accounts:
        if row.get('provider') != provider or row.get('error'):
            continue
        meters = []
        for item in row.get('windows') or []:
            used = item.get('used')
            if item.get('unlimited') or not number(used) or used > 100:
                continue
            label = item.get('name') or 'Usage'
            meter = {'meterId': str(len(meters)), 'label': label, 'usedPercent': used,
                     'status': 'exceeded' if used == 100 else 'warning' if used >= 80 else 'ok'}
            if label.lower() in windows:
                meter['window'] = windows[label.lower()]
            if item.get('resetsAt'):
                meter['resetsAt'] = item['resetsAt']
            meters.append(meter)
        if meters:
            pools.append({'poolId': str(len(pools)), 'label': provider, 'meters': meters})
    if len(pools) == 1:
        pools[0]['poolId'] = 'plan'
    for i, pool in enumerate(pools, 1):
        if len(pools) > 1:
            pool['label'] += f' #{i}'
    return {'pools': pools}


class Quota:
    """Never hold the ACP reader or an approval up on a vendor request."""

    def __init__(self, send):
        self.send = send
        self.program = shutil.which('magpie')
        self.selection = None
        self.snapshot = {'pools': []}
        self.expires = 0
        self.lock = threading.Lock()
        self.busy = False

    def request(self, request_id):
        with self.lock:
            self.send({'jsonrpc': '2.0', 'id': request_id, 'result': self.snapshot})

    def refresh(self, session, model, usage=None):
        if not self.program:
            return
        with self.lock:
            selected = (session, model, usage)
            if self.selection is None or self.selection[:2] != selected[:2]:
                self.expires = 0
                self.snapshot = {'pools': []}
                self.publish()
            elif self.expires > time.monotonic() and (usage is None or self.selection[2] is not None):
                return
            self.selection = selected
            if self.busy:
                return
            self.busy = True
        threading.Thread(target=self.load, args=selected, daemon=True).start()

    def publish(self):
        self.send({'jsonrpc': '2.0', 'method': 'quota/status_update', 'params': self.snapshot})

    def read(self, *args):
        return subprocess.check_output([self.program, *args], stdin=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, timeout=25, text=True)

    def load(self, session, model, usage):
        provider = os.environ.get('HORON_TERN_QUOTA_PROVIDER') or model.partition('/')[0]
        account = None
        cost = 0
        if usage is not None and not os.environ.get('HORON_TERN_QUOTA_PROVIDER'):
            try:
                routed, account, cost = session_usage(self.read('usage', '--csv', 'today'), session)
                provider = routed or provider
            except (OSError, subprocess.SubprocessError, ValueError, KeyError, csv.Error):
                pass
        try:
            accounts = json.loads(self.read('quota', '--json')) if provider and provider != 'group' else []
            matched = [row for row in accounts if account and row.get('user') == account and row.get('provider') == provider]
            snapshot = quota_snapshot(matched or accounts, provider)
        except (OSError, subprocess.SubprocessError, ValueError, TypeError, AttributeError):
            snapshot = {'pools': []}
        with self.lock:
            self.busy = False
            current = self.selection
            if (session, model, usage) == current:
                self.expires = time.monotonic() + 60
                self.snapshot = snapshot
                self.publish()
                if cost > 0 and usage:
                    self.send({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
                        'sessionId': session, 'update': {'sessionUpdate': 'usage_update', **usage,
                                                        'cost': {'currency': 'USD', 'amount': cost}}}})
                return
        if current:
            self.refresh(*current)


class Spend:
    def __init__(self, home):
        self.path = home / 'cache' / 'models_dev_pricing.json'
        self.model = ''
        self.provider = ''
        self.total = 0.0
        self.price = None
        self.pending = None

    def select(self, model, provider=''):
        if not model or (model == self.model and provider == self.provider):
            return
        self.model, self.provider = model, provider
        self.price = None
        vendor, _, bare = model.partition('/')
        try:
            with self.path.open('rb') as stream:
                providers = json.load(stream)['providers']
            table = providers.get({'claude': 'anthropic', 'gemini': 'google'}.get(provider, provider), {})
            self.price = table.get(model)
            if self.price is None and bare and vendor == provider:
                self.price = table.get(bare)
        except (OSError, ValueError, TypeError, KeyError, AttributeError):
            return

    def record(self, event):
        self.pending = None
        if not isinstance(self.price, dict) or not isinstance(event, dict):
            return
        incoming, outgoing = event.get('input'), event.get('output')
        if not (number(incoming) and number(outgoing)):
            return
        read = event.get('cache_read_input') or 0
        write = event.get('cache_creation_input') or 0
        if not (number(read) and number(write)):
            return
        # Same inclusive/split convention as metered_usage_cost_usd.
        if self.provider == 'openai' or self.model.startswith('openai/') or (not write and read <= incoming):
            incoming = max(0, incoming - read - write)
        cost = 0.0
        for kind, count in [('input', incoming), ('output', outgoing), ('cache_read', read), ('cache_write', write)]:
            if count:
                price = self.price.get(kind + '_usd_per_mtok')
                if not number(price):
                    return
                cost += count * price / 1_000_000
        if math.isfinite(cost):
            self.total += cost
            self.pending = {'currency': 'USD', 'amount': self.total}
