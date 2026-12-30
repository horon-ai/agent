// This entire module and every extension import execute inside QuickJS.
import { Check } from 'typebox/value';
import factories from 'pi:entries';

const events = {
  session_start: 'session.start',
  session_shutdown: 'session.end',
  turn_start: 'turn.start',
  turn_end: 'turn.end',
  agent_start: 'turn.start',
  agent_end: 'turn.end',
  tool_execution_start: 'tool.before',
  tool_execution_end: 'tool.after',
};
const tools = new Map(),
  commands = new Map(),
  hooks = new Map(),
  bus = new Map();
const flags = new Map(),
  status = new Map(),
  notices = [],
  entries = [];
let registering = true,
  turnIndex = -1,
  signal,
  commandOutput;
function unsupported(name) {
  throw new Error(
    `Unsupported pi feature: ${name}. Horon exposes isolated tools, commands and metadata observers only.`,
  );
}
function register(table, key, value) {
  if (!registering) unsupported(`dynamic registration of ${key}`);
  if (table.has(key)) throw new Error(`Duplicate pi declaration: ${key}`);
  table.set(key, value);
}
function subscribe(table, key, handler) {
  if (!table.has(key)) table.set(key, new Set());
  const listeners = table.get(key);
  listeners.add(handler);
  return () => listeners.delete(handler);
}
function notify(text) {
  const line = String(text).slice(0, 4096);
  if (commandOutput && commandOutput.length < 32) commandOutput.push(line);
  if (notices.length === 32) notices.shift();
  notices.push(line);
}
function setStatus(key, text) {
  if (text == null) status.delete(key);
  else status.set(key, String(text).slice(0, 4096));
}
const ui = {
  notify,
  setStatus,
  theme: surface('theme', {
    fg: (_, text) => text,
    bg: (_, text) => text,
    bold: String,
    italic: String,
    underline: String,
    strikethrough: String,
    inverse: String,
  }),
  setWidget: (key, lines) => setStatus(key, lines?.join('\n')),
  setWorkingMessage: (text) => setStatus('working', text),
  setWorkingIndicator: (item) => setStatus('indicator', item?.frames?.[0]),
  setTitle: (text) => setStatus('title', text),
};
function surface(name, members) {
  return new Proxy(members, {
    get(target, prop) {
      if (prop in target || prop === 'then' || typeof prop !== 'string') return target[prop];
      return unsupported(`${name}.${prop}`);
    },
  });
}
const context = surface('ctx', {
  hasUI: false,
  ui: surface('ctx.ui', ui),
  model: undefined,
  get signal() {
    return signal;
  },
  sessionManager: surface('sessionManager', {
    getEntries: () => entries.slice(),
    getBranch: () => entries.slice(),
    getSessionFile: () => undefined,
  }),
});
const api = surface('pi', {
  registerTool(tool) {
    if (typeof tool.execute !== 'function' || !tool.parameters)
      unsupported(`tool ${tool.name} without schema or execute`);
    register(tools, tool.name, tool);
  },
  registerCommand(name, spec) {
    if (typeof spec.handler !== 'function') unsupported(`command ${name} without handler`);
    register(commands, name, spec);
  },
  registerFlag(name, spec) {
    register(flags, name, spec.default);
  },
  getFlag: (name) => flags.get(name),
  getCommands: () => [...commands].map(([name, { description }]) => ({ name, description, source: 'extension' })),
  getAllTools: () =>
    [...tools.values()].map(({ name, description, parameters }) => ({ name, description, parameters })),
  getActiveTools: () => [...tools.keys()],
  on(name, handler) {
    if (!Object.hasOwn(events, name) || !registering) unsupported(`event ${name}`);
    return subscribe(hooks, name, handler);
  },
  events: {
    on: (name, handler) => subscribe(bus, name, handler),
    emit(name, data) {
      for (const fn of bus.get(name) ?? []) fn(data);
    },
  },
  appendEntry(customType, data) {
    entries.push({ type: 'custom', customType, data });
  },
});

async function observe({ event, metadata }) {
  if (event === 'turn.start') turnIndex++;
  for (const [type, handlers] of hooks) {
    if (events[type] !== event) continue;
    const value = { type, horon: metadata };
    if (type.startsWith('turn_')) Object.assign(value, { turnIndex, timestamp: Date.now() });
    if (type === 'tool_execution_start')
      Object.assign(value, { toolName: metadata.tool, toolCallId: metadata.call_id });
    if (type === 'tool_execution_end') value.isError = metadata.outcome !== 'ok';
    for (const handler of handlers) {
      if ((await handler(value, context)) != null) unsupported(`return value from ${type}`);
    }
  }
}

async function dispatch({ id, method, params }) {
  if (method === 'register') {
    for (const factory of factories) await factory(api);
    // A session may already be open at install time. Run its startup listeners
    // once on load, including the probe, so tools registered here are declared.
    await observe({ event: 'session.start', metadata: { source: 'load' } });
    registering = false;
    if (!tools.size && !commands.size && !hooks.size) unsupported('empty extension');
    return {
      tools: [...tools.values()].map(({ name, description, parameters }) => ({
        name,
        description,
        input_schema: parameters,
      })),
      commands: api.getCommands().map(({ name, description }) => ({ name, description: description || name })),
      events: [...new Set([...hooks.keys()].map((name) => events[name]))],
    };
  }
  if (method === 'observer/notify') {
    if (params.event === 'session.start') return;
    try {
      await observe(params);
    } catch (err) {
      notify(`Observer error: ${err.message}`);
    }
    return;
  }
  const listeners = new Set();
  signal = {
    aborted: false,
    addEventListener: (name, fn) => {
      if (name === 'abort') listeners.add(fn);
    },
    removeEventListener: (_, fn) => listeners.delete(fn),
    throwIfAborted() {
      if (this.aborted) throw new Error('Cancelled');
    },
  };
  globalThis.cancel = () => {
    signal.aborted = true;
    for (const fn of listeners) fn();
  };
  if (method === 'command/invoke') {
    if (params.command === 'pi-status')
      return [...status.values(), ...notices.splice(0)].join('\n') || 'No pi notifications.';
    const command = commands.get(params.command);
    if (!command) unsupported(`command ${params.command}`);
    commandOutput = [];
    try {
      const result = await command.handler(params.arguments.text, context);
      return result ?? (commandOutput.join('\n') || 'OK');
    } finally {
      commandOutput = undefined;
    }
  }
  if (method !== 'tool/call' || !tools.has(params.tool)) unsupported(method);
  const tool = tools.get(params.tool);
  if (!Check(tool.parameters, params.arguments)) throw new Error(`Invalid arguments for ${params.tool}`);
  const result = await tool.execute(
    String(id),
    params.arguments,
    signal,
    (update) => {
      for (const item of update.content ?? []) if (item.type === 'text') notify(item.text);
    },
    context,
  );
  if (
    !Array.isArray(result?.content) ||
    result.content.some((x) =>
      x.type === 'text'
        ? typeof x.text !== 'string'
        : x.type !== 'image' || typeof x.data !== 'string' || typeof x.mimeType !== 'string',
    )
  )
    unsupported('tool result');
  if (result.terminate) unsupported('terminate');
  if (result.isError) throw new Error(result.content.map((item) => item.text).join('\n'));
  if (tool.outputSchema && !Check(tool.outputSchema, result.structuredContent))
    throw new Error(`Invalid output for ${params.tool}`);
  return result;
}
// Only strings cross the VM boundary. No Node object or host callback is exposed.
globalThis.request = async (json) => {
  try {
    return JSON.stringify({ result: await dispatch(JSON.parse(json)) });
  } catch (err) {
    return JSON.stringify({ error: String(err?.message ?? err).slice(0, 1024) });
  }
};
