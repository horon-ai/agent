import { expect, test } from "bun:test"
import { agent, connect } from "./horon.agent.js"

test("tells magpie where Horon keeps its model and reads the Library", async () => {
  expect(agent).toMatchObject({
    id: "horon",
    config: "~/.horon/config.toml",
    format: "toml",
    model: "provider.default_model",
    library: {
      instructions: "~/.horon/RULES.md",
      mcp: "~/.horon/mcp.json",
      mcpFormat: "claude",
      skills: "~/.horon/skills",
    },
  })
  const pkg = await Bun.file(new URL("./package.json", import.meta.url)).json()
  expect(pkg.magpie.agent).toBe("./horon.agent.js")
  expect(pkg.magpie.icon).toBe(agent.icon)
  expect(new URL(agent.icon).pathname.endsWith("/packages/docs-site/horon-owl.png")).toBe(true)
})

test("gives each bundled subagent its own editable model in Horon's config", () => {
  const fields = Object.fromEntries(agent.settings.map(({ key, type, path }) => [key, [type, path]]))
  expect(fields).toMatchObject({
    "subagent-default": ["text", "subagents.default.model"],
    "subagent-plan": ["text", "subagents.plan.model"],
    "subagent-memory": ["text", "subagents.memory.model"],
    "subagent-worker": ["text", "subagents.worker.model"],
    "subagent-reviewer": ["text", "subagents.reviewer.model"],
    "subagent-tiny": ["text", "subagents.tiny.model"],
    "subagent-scout": ["text", "subagents.scout.model"],
    "subagent-security-reviewer": ["text", "subagents.security-reviewer.model"],
  })
})

test("points Horon's default profile at magpie's gateway with every model it offers", () => {
  const out = connect({
    gateway: { url: "http://127.0.0.1:3425", v1: "http://127.0.0.1:3425/v1", key: "magpie-horon" },
    model: { id: "group/deepseek-v4.1-flash", name: "deepseek-v4.1-flash" },
    models: [
      { id: "group/deepseek-v4.1-flash", context: 1048576, images: true, efforts: ["high"] },
      { id: "claude/claude-opus-5-5", context: 200000, efforts: [] },
      { id: "local/unknown", context: 0 },
    ],
    agent: { id: "horon", config: "/home/u/.horon/config.toml" },
  })
  expect(out).toEqual({
    "provider.default_provider": "magpie-plugin",
    "providers.magpie-plugin": {
      type: "openai-compatible",
      base_url: "http://127.0.0.1:3425/v1",
      api_key: "magpie-horon",
      session_header: "x-session-affinity",
      default_model: "group/deepseek-v4.1-flash",
      models: [
        { id: "group/deepseek-v4.1-flash", reasoning: true, context_window: 1048576, input: ["text", "image"] },
        { id: "claude/claude-opus-5-5", context_window: 200000 },
        { id: "local/unknown" },
      ],
    },
  })
})
