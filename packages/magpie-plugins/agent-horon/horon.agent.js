// Horon keeps its settings in ~/.horon/config.toml. A model request goes to
// the profile `[provider] default_provider` names, `[providers.<name>]`,
// whose `type` picks the wire; the model is the profile's `default_model`,
// then `[provider] default_model`. magpie writes a `magpie-plugin` profile on
// its gateway's Chat Completions endpoint, makes it the default, and puts the
// picked model in both places, so a profile the user wrote keeps its own.
const ICON = "https://raw.githubusercontent.com/horon-ai/agent/dev/packages/docs-site/horon-owl.png"

export const agent = {
  id: "horon",
  name: "Horon",
  icon: ICON,
  bin: "horon",
  dir: "~/.horon",
  // HORON_HOME moves the whole home; this plugin follows ~/.horon only,
  // because magpie expands a variable with no fallback when it is unset.
  config: "~/.horon/config.toml",
  format: "toml",
  model: "provider.default_model",
  ua: ["horon-agent"],
  // the gateway asks the level picked on the row for a request that names
  // none; /effort in Horon still names its own
  effort: true,
  notice: "Horon reads config.toml when a session starts: start a new session to use the new model.",
  // RULES.md in the home is a sticky rule Horon always applies; mcp.json
  // takes the `mcpServers` map; skills/ holds SKILL.md folders.
  library: {
    instructions: "~/.horon/RULES.md",
    mcp: "~/.horon/mcp.json",
    mcpFormat: "claude",
    skills: "~/.horon/skills",
  },
}

// Not `magpie`: a profile the user wrote by hand under that name keeps its
// models as [[providers.magpie.models]] array tables, which magpie's TOML
// writer cannot replace with an inline array, so it refuses the whole edit.
const PROFILE = "magpie-plugin"

// One entry of the profile's `models`: the context window only when magpie
// knows it (Horon takes a positive limit), image input when the model reads
// images, and /effort when the model has reasoning levels.
const entry = (m) => {
  const out = { id: m.id }
  if ((m.efforts ?? []).length > 0) out.reasoning = true
  if (m.context > 0) out.context_window = m.context
  if (m.images) out.input = ["text", "image"]
  return out
}

export function connect({ gateway, model, models }) {
  const profile = {
    type: "openai-compatible",
    base_url: gateway.v1,
    // the agent's own key, so Usage counts Horon's requests under it
    api_key: gateway.key,
    // magpie keeps one upstream conversation per Horon session with it
    session_header: "x-session-affinity",
    models: (models ?? []).map(entry),
  }
  if (model?.id) profile.default_model = model.id
  return {
    "provider.default_provider": PROFILE,
    // one key, so switching off takes the whole profile out again
    [`providers.${PROFILE}`]: profile,
  }
}
