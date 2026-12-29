// Only this trusted wrapper runs in Node. GUEST_SOURCE is a string literal
// supplied by the installer, never an import in the Node module graph.
const { createHash } = require('node:crypto');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { createInterface } = require('node:readline');
const { Worker, isMainThread, parentPort } = require('node:worker_threads');
const { newQuickJSWASMModuleFromVariant } = require('quickjs-emscripten-core');
const variant = require('@jitl/quickjs-singlefile-cjs-release-sync').default;

async function sandbox() {
  const engine = await newQuickJSWASMModuleFromVariant(variant);
  const vm = engine.newContext();
  vm.runtime.setMemoryLimit(48 * 1024 * 1024);
  vm.runtime.setMaxStackSize(512 * 1024);
  let deadline = Date.now() + 2000;
  vm.runtime.setInterruptHandler(() => Date.now() > deadline);
  vm.unwrapResult(
    vm.evalCode(`
    globalThis.TextEncoder = class {
      encode(text = '') { return Uint8Array.from(unescape(encodeURIComponent(text)), c => c.charCodeAt(0)); }
    };
    globalThis.Buffer = { byteLength(text, encoding = 'utf8') {
      if (encoding !== 'utf8' && encoding !== 'utf-8') throw Error('Only UTF-8 is supported');
      return new TextEncoder().encode(text).length;
    }};
    globalThis.console = { log() {}, warn() {}, error() {}, info() {}, debug() {} };
  `),
  ).dispose();
  vm.unwrapResult(vm.evalCode(GUEST_SOURCE)).dispose();
  parentPort.on('message', async (frame) => {
    if (frame.method === 'cancel') {
      vm.unwrapResult(vm.evalCode('globalThis.cancel?.()')).dispose();
      return;
    }
    deadline = Date.now() + 2000;
    const request = vm.getProp(vm.global, 'request');
    const payload = vm.newString(JSON.stringify(frame));
    const promise = vm.unwrapResult(vm.callFunction(request, vm.undefined, payload));
    request.dispose();
    payload.dispose();
    try {
      while (Date.now() <= deadline) {
        const state = vm.getPromiseState(promise);
        if (state.type === 'fulfilled') {
          const answer = vm.getString(state.value);
          state.value.dispose();
          if (Buffer.byteLength(answer) > 1000000) throw Error('pi response exceeds frame limit');
          parentPort.postMessage(JSON.parse(answer));
          return;
        }
        if (state.type === 'rejected') throw Error('pi execution failed');
        const jobs = vm.unwrapResult(vm.runtime.executePendingJobs(32));
        if (!jobs) await new Promise((resolve) => setTimeout(resolve, 10));
        else await new Promise((resolve) => setImmediate(resolve));
      }
      throw Error('pi execution timed out');
    } finally {
      promise.dispose();
    }
  });
}

const hash = (data) => createHash('sha256').update(data).digest('hex');
function send(id, body) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, ...body }) + '\n');
}
function fail(reason) {
  process.stderr.write(
    `pi: ${String(reason)
      .replace(/[\x00-\x1f\x7f]/g, ' ')
      .slice(0, 1024)}\n`,
  );
  process.exit(1);
}
function serve() {
  const worker = new Worker(__filename, { resourceLimits: { maxOldGenerationSizeMb: 160 } });
  const probe = process.argv[2] === '--probe';
  const queue = [];
  let current,
    timer,
    registration,
    initialized = false;
  function start(frame) {
    current = frame;
    // Independent wall clock also covers slow built-ins and uncooperative JS.
    timer = setTimeout(() => fail('execution timed out'), 4000);
    worker.postMessage(frame);
  }
  function pump() {
    if (current || !queue.length) return;
    const frame = queue.shift();
    const { method, id, params } = frame;
    if (method === 'shutdown') {
      send(id, { result: {} });
      worker.terminate();
      process.stdin.destroy();
      return;
    }
    if (method === 'initialize' && !initialized && params.package_id === PACKAGE_ID) {
      const declaration = readFileSync(join(__dirname, 'extension.toml'));
      if (!declaration.toString().startsWith(`# pi ${hash(JSON.stringify(registration))}\n`))
        fail('registration changed since install');
      initialized = true;
      const capabilities = ['command/invoke'];
      if (registration.tools.length) capabilities.push('tool/call');
      if (registration.events.length) capabilities.push('observer/notify');
      send(id, {
        result: { protocol: { min: '1.0', max: '1.0' }, capabilities, declaration_digest: hash(declaration) },
      });
      pump();
    } else if (initialized && ['tool/call', 'command/invoke', 'observer/notify'].includes(method)) {
      start(frame);
    } else fail('unexpected method or package id');
  }
  worker.on('error', (err) => fail(err.message.slice(0, 512)));
  worker.on('message', ({ result, error }) => {
    clearTimeout(timer);
    if (current.method === 'register') {
      if (error || !result) fail(error || 'no declarations');
      if (probe) {
        process.stdout.write(JSON.stringify(result));
        worker.terminate();
        return;
      }
      registration = result;
    } else if (current.id !== undefined && !current.cancelled) {
      // The CLI can print command answers directly. Never forward terminal escapes.
      if (current.method === 'command/invoke' && typeof result === 'string') {
        result = result.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g, '');
      }
      send(
        current.id,
        error !== undefined ? { error: { code: -32000, message: String(error) } } : { result: result ?? null },
      );
    }
    current = undefined;
    pump();
  });
  start({ method: 'register' });
  if (probe) return;
  const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
  lines.on('line', (line) => {
    const frame = JSON.parse(line);
    if (frame.method === 'cancel') {
      const id = frame.params.request_id;
      if (current?.id === id) {
        current.cancelled = true;
        worker.postMessage(frame);
      }
      const index = queue.findIndex((item) => item.id === id);
      if (index >= 0) queue.splice(index, 1);
      return;
    }
    if (queue.length >= 128) fail('pi request queue full');
    queue.push(frame);
    pump();
  });
  process.stdin.on('end', () => worker.terminate());
}
if (isMainThread) serve();
else
  sandbox().catch((err) => {
    throw err;
  });
