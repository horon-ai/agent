import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

// Keep the declaration beside this file even when bundled inside a plugin.
const declaration = readFileSync(new URL('./extension.toml', import.meta.url));
const declaration_digest = createHash('sha256').update(declaration).digest('hex');
const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of lines) {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) continue;
  let result;
  if (method === 'initialize') {
    result = { protocol: { min: '1.0', max: '1.0' }, capabilities: ['tool/call'], declaration_digest };
  } else if (method === 'tool/call' && params.tool === 'greet') {
    result = `Hello ${params.arguments.name} from ${process.env.HORON_PACKAGE_KIND}!`;
  } else if (method === 'shutdown') {
    result = {};
  } else {
    console.log(JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32601, message: 'Unknown method or tool' } }));
    continue;
  }
  console.log(JSON.stringify({ jsonrpc: '2.0', id, result }));
  if (method === 'shutdown') break;
}
