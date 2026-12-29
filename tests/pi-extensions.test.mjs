// Run after the package-compat build. Only the model's tool selection is scripted.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

const agent = resolve(process.env.HORON_TEST_BINARY ?? 'target/debug/horon-agent');
function fixture(t) {
  const home = mkdtempSync(join(tmpdir(), 'hrpi-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const rt = join(home, 'rt');
  mkdirSync(rt, { mode: 0o700 });
  const env = {
    PATH: process.env.PATH,
    HOME: home,
    HORON_HOME: home,
    HORON_AGENT_RUNTIME_DIR: rt,
    HORON_AGENT_SOCKET: join(rt, 'pi.sock'),
    HORON_AGENT_MEMORY_ENABLED: '0',
    HORON_AGENT_RUN_MCP: '0',
    HORON_AGENT_NON_INTERACTIVE: '1',
    HORON_AGENT_NO_AUTO_UPDATE: '1',
    OPENAI_API_KEY: 'pi-private-canary',
  };
  const options = { env, cwd: home, timeout: 60000 };
  const run = async (...args) => (await promisify(execFile)(agent, args, options)).stdout;
  return { home, options, run, pkg: (...args) => run('package', ...args) };
}

async function examples(home) {
  const response = await fetch(
    'https://registry.npmjs.org/@earendil-works/pi-coding-agent/-/pi-coding-agent-1.12.0.tgz',
    { signal: AbortSignal.timeout(30000) },
  );
  const archive = Buffer.from(await response.arrayBuffer());
  assert.equal(
    createHash('sha512').update(archive).digest('base64'),
    'DI7YaoRnLoudJD1Foj+eN1aqTuXowMkM8Biix+IAstlSNPOMSdcESqQO8/YGLenf/JZOBzt5Cgc4FZs+ZANtXQ==',
  );
  execFileSync('tar', ['xz', '-C', home, 'package/examples/extensions'], { input: archive });
  return join(home, 'package/examples/extensions');
}

async function model(t, home) {
  let next, answer;
  const server = createServer(async (req, res) => {
    let body = '';
    for await (const chunk of req) body += chunk;
    const result = JSON.parse(body).messages?.findLast((m) => m.role === 'tool');
    const call = next && !result;
    if (result) answer = result.content;
    const delta = call
      ? { tool_calls: [{ id: 'pi_call', index: 0, type: 'function', function: next }] }
      : { content: 'finished' };
    const frame = (delta, finish_reason) =>
      `data: ${JSON.stringify({ id: 'chatcmpl-pi', model: 'qa-model', object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason }] })}\n\n`;
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.end(
      frame({ role: 'assistant', ...delta }, null) + frame({}, call ? 'tool_calls' : 'stop') + 'data: [DONE]\n\n',
    );
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  writeFileSync(
    join(home, 'config.toml'),
    `[provider]
default_provider = "qa"
default_model = "qa-model"
[providers.qa]
type = "openai-compatible"
base_url = "http://127.0.0.1:${server.address().port}/v1"
auth = "none"
default_model = "qa-model"
models = [{id="qa-model"}]
`,
  );
  return async (run, name, args) => {
    next = { name, arguments: JSON.stringify(args) };
    answer = undefined;
    await run('run', 'test pi call', '--no-session', '--no-update', '--max-time', '15');
    next = undefined;
    assert.ok(answer, `no result received from ${name}`);
    return typeof answer === 'string' ? answer : JSON.stringify(answer);
  };
}

async function acp({ home, options }, clientName, version) {
  const child = spawn(agent, ['acp'], { ...options, timeout: 15000 });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let transcript = '';
  child.stderr.on('data', (chunk) => {
    transcript += chunk;
  });
  async function request(id, method, params) {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    while (true) {
      const { value } = await lines.next();
      assert.ok(value, transcript.slice(-1500));
      const frame = JSON.parse(value);
      transcript += value;
      if (frame.method === 'session/request_permission') {
        const option = frame.params.options.find((item) => item.kind === 'allow_once');
        child.stdin.write(
          JSON.stringify({
            jsonrpc: '2.0',
            id: frame.id,
            result: { outcome: { outcome: 'selected', optionId: option.optionId } },
          }) + '\n',
        );
      }
      if (frame.id === id && !frame.method) {
        assert.ok(!frame.error, JSON.stringify(frame.error));
        return frame.result;
      }
      if (method === 'session/prompt' && transcript.includes('Event from /emit command: proof')) return;
    }
  }
  try {
    const info = { name: clientName, version: '1.0.5' };
    const init = await request(
      1,
      'initialize',
      version === 1
        ? { protocolVersion: 1, clientInfo: info, clientCapabilities: {} }
        : { protocolVersion: 2, info, capabilities: {} },
    );
    assert.equal(init.protocolVersion, version);
    const { sessionId } = await request(
      2,
      'session/new',
      version === 1 ? { cwd: home, mcpServers: [] } : { cwd: home },
    );
    await request(3, 'session/prompt', {
      sessionId,
      prompt: [{ type: 'text', text: '/pi-event-bus:emit proof' }],
    });
    while (version === 2 && !transcript.includes('Event from /emit command: proof')) {
      const { value } = await lines.next();
      if (!value) break;
      transcript += value;
    }
    assert.match(transcript.slice(-3000), /Event from \/emit command: proof/);
  } finally {
    child.kill();
  }
}

test('public pi sources run via the catalog, model round trip and ACP clients', { timeout: 180000 }, async (t) => {
  const f = fixture(t);
  const { home, options, run, pkg } = f;
  const dir = await examples(home);
  const call = await model(t, home);
  await pkg('install', join(dir, 'hello.ts'));
  assert.match(await call(run, 'ext__pi-hello__hello', { name: 'Ada' }), /Hello, Ada!/);
  assert.match(
    await call(run, 'ext__pi-hello__hello', { name: 42 }),
    /child refused the request \(JSON-RPC code -32000\)/,
  );
  await pkg('install', join(dir, 'with-deps'));
  assert.match(
    await call(run, 'ext__pi-extension-with-deps__parse_duration', { duration: '2 days' }),
    /172800000 milliseconds/,
  );
  await pkg('install', 'npm:@fitchmultz/pi-calculator@4.1.24');
  assert.match(
    await call(run, 'ext__pi-fitchmultz-pi-calculator__calculator', { expression: '0.1 + 0.2' }),
    /"0\.3"/,
  );
  await pkg('install', join(dir, 'event-bus.ts'));
  assert.match(await pkg('invoke', 'pi-event-bus:pi-status'), /Session started/);
  assert.match(await pkg('invoke', 'pi-event-bus:emit', 'hello'), /Event from \/emit command: hello/);
  assert.match(await pkg('list'), /pi-extension-with-deps 1\.5\.2/);
  await pkg('install', join(dir, 'status-line.ts'));
  assert.match(await pkg('invoke', 'pi-status-line:pi-status'), /Ready/);
  await assert.rejects(pkg('install', join(dir, 'protected-paths.ts')), /Unsupported pi feature: event tool_call/);
  await pkg('verify');
  const daemon = spawn(agent, ['serve', '--no-update'], { ...options, stdio: 'ignore' });
  try {
    for (let i = 0; i < 200 && !existsSync(options.env.HORON_AGENT_SOCKET); i++) await delay(50);
    assert.ok(existsSync(options.env.HORON_AGENT_SOCKET));
    for (const [name, version] of [
      ['editor', 1],
      ['tern', 1],
      ['editor', 2],
    ]) {
      await t.test(`${name} ACP v${version}`, () => acp(f, name, version));
    }
    await pkg('disable', 'pi-event-bus');
    await assert.rejects(pkg('invoke', 'pi-event-bus:emit', 'disabled'), /stale|not part|no package/);
    await pkg('enable', 'pi-event-bus');
    assert.match(await pkg('invoke', 'pi-event-bus:emit', 'again'), /command: again/);
    await pkg('remove', 'pi-event-bus');
    assert.match(await pkg('list'), /pi-event-bus .*removed/);
    await assert.rejects(pkg('invoke', 'pi-event-bus:emit', 'gone'), /stale|not part|no package/);
  } finally {
    if (daemon.exitCode === null && !daemon.signalCode) {
      const stopped = once(daemon, 'exit');
      daemon.kill();
      await stopped;
    }
  }
});

test(
  'pi registration is isolated and a failed replacement preserves the previous copy',
  { timeout: 120000 },
  async (t) => {
    const { home, pkg } = fixture(t);
    const file = join(home, 'demo.js');
    writeFileSync(
      file,
      `export default pi => pi.registerCommand('env', {handler: (module) => {
    try { return require(module).readFileSync('extension.toml', 'utf8'); }
    catch { return [typeof process, typeof globalThis.require, typeof fetch].join(','); }
  }})`,
    );
    await pkg('install', file);
    assert.match(await pkg('invoke', 'pi-demo:env', 'node:fs'), /undefined,undefined,undefined/);
    await assert.rejects(pkg('install', file), /already|replace/);
    for (const [body, reason] of [
      [`pi.on('tool_call', () => ({block:true}))`, /Unsupported pi feature: event tool_call/],
      [`while (true) {}`, /interrupted|timed out/],
      [`pi.exec('sh', [])`, /Unsupported pi feature: pi.exec/],
    ]) {
      writeFileSync(file, `export default pi => { ${body} }`);
      await assert.rejects(pkg('install', file, '--replace'), reason);
    }
    assert.match(await pkg('invoke', 'pi-demo:env', 'node:fs'), /undefined,undefined,undefined/);
    writeFileSync(file, `export default pi => pi.registerCommand('env', {handler: () => 'updated'})`);
    await pkg('install', file, '--replace');
    assert.match(await pkg('invoke', 'pi-demo:env'), /updated/);
  },
);

test(
  'one installed bundle shares events, cancels pending work and refuses version conflicts',
  { timeout: 60000 },
  async (t) => {
    const { home, pkg, options } = fixture(t);
    const root = join(home, 'group');
    mkdirSync(root);
    const manifest = join(root, 'package.json');
    const spec = { name: 'group', version: '1.2.3', pi: { extensions: ['listen.ts', './listen.ts', 'emit.js'] } };
    writeFileSync(manifest, '{broken');
    await assert.rejects(pkg('install', root), /parse .*package\.json/);
    writeFileSync(manifest, JSON.stringify(spec));
    writeFileSync(
      join(root, 'listen.ts'),
      `import {Type} from '@mariozechner/pi-ai';
    export default pi => {
      let seen = '';
      pi.events.on('local', (data: string) => { seen += data; });
      pi.on('turn_start', () => { pi.events.emit('local', 'turn'); });
      pi.registerCommand('read', {handler: () => seen});
      pi.registerTool({name:'wait', description:'wait for cancellation', parameters:Type.Object({}),
        execute: (_, args, signal) => new Promise(resolve => signal.addEventListener('abort', () => {
          seen += '-cancelled'; resolve({content:[]});
        }))});
    }`,
    );
    writeFileSync(
      join(root, 'emit.js'),
      `export default pi => pi.on('session_start', () => { pi.events.emit('local','start-'); });`,
    );
    await pkg('install', root);
    const record = JSON.parse(readFileSync(join(home, 'packages/installed.json'), 'utf8')).packages['pi-group'];
    const copy = join(home, 'packages/store', record.digest);
    const child = spawn(process.execPath, [join(copy, record.executable), copy], { ...options, timeout: 10000 });
    t.after(() => child.kill());
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    const send = (id, method, params) =>
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    send(1, 'initialize', { package_id: 'pi-group' });
    assert.equal(JSON.parse((await lines.next()).value).id, 1);
    send(undefined, 'observer/notify', { event: 'turn.start', metadata: { seq: 1 } });
    send(5, 'command/invoke', { command: 'read', arguments: { text: '' } });
    assert.equal(JSON.parse((await lines.next()).value).result, 'start-turn');
    send(2, 'tool/call', { tool: 'wait', arguments: {} });
    send(undefined, 'cancel', { request_id: 2 });
    send(3, 'command/invoke', { command: 'read', arguments: { text: '' } });
    assert.deepEqual(JSON.parse((await lines.next()).value), {
      id: 3,
      jsonrpc: '2.0',
      result: 'start-turn-cancelled',
    });
    send(4, 'shutdown', {});
    await once(child, 'exit');
    writeFileSync(
      manifest,
      JSON.stringify({ ...spec, peerDependencies: { '@earendil-works/pi-coding-agent': '>=999' } }),
    );
    await assert.rejects(pkg('install', root, '--replace'), /Incompatible peer/);
  },
);
