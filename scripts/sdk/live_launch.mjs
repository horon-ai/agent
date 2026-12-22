// Start and stop a private instance with the TypeScript SDK, which must be built:
// live_launch.mjs <horon-agent binary>.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { HoronAgentClient } from "../../packages/sdk/typescript/dist/index.js";

const client = await HoronAgentClient.launch({ binary: path.resolve(process.argv[2]), inheritLogins: false });
const home = client.instanceHome;
assert.ok(home && fs.existsSync(home), "a running instance has a home");
const session = await client.createSession(process.cwd());
assert.ok(session.session_id, JSON.stringify(session));
await client.close();
assert.ok(!fs.existsSync(home), `${home} is left behind`);
console.log("the TypeScript SDK started and stopped an instance");
