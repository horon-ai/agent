# Personas: the agent's name and voice

A persona gives Horon another name and a voice: tone, formality, length, emoji, the Korean speech level, how to address the user and how to refer to itself. It changes prose only. Tools, permissions, approvals, the model, memory, safety and the work and verification rules stay as they are, and the agent never claims to be human. With no persona selected (the built-in `horon`), the prompt is exactly the default one.

## Where personas live

| Selector | File | Can be the default |
| --- | --- | --- |
| `horon` | built in | yes |
| `<id>` | `$HORON_HOME/personas/<id>.toml` (usually `~/.horon/personas/`) | yes |
| `project:<id>` | `<working directory>/.horon/personas/<id>.toml` | no: only for one session or one run |

A project persona is never applied unless you name it with `project:`, so opening a repository cannot change the persona. An id is 1-48 lowercase letters, digits, `-` or `_`.

## Common tasks

| Goal | Command |
| --- | --- |
| See the active persona | `horon persona show`, or `/persona` in the TUI |
| List all personas | `horon persona list` (`--json` for scripts) |
| Create one from the commented template | `horon persona new mira` (`--from <selector>` copies another) |
| Change a field | `horon persona set mira korean.speech_level haeyo` |
| Check a file you edited by hand | `horon persona validate mira` |
| Make it the default for new sessions | `horon persona use mira` (or `[persona] active = "mira"`, `HORON_AGENT_PERSONA=mira`) |
| Use one for this session only | `/persona session mira` or `/persona session project:repo`; `/persona session reset` undoes it |
| Use one for a single run | `horon run --persona mira "…"` |
| Go back to the built-in | `horon persona reset` |
| Delete one | `horon persona delete mira` (not `horon`, not the current default) |

`set` takes dotted keys. List keys (`voice.tone`, `banned_phrases`, `boundaries.always`, …) take comma-separated values; an empty value removes the key; put `--` before a value that starts with `-`. A rejected edit leaves the file unchanged.

## File keys

| Key | Values |
| --- | --- |
| `name` (required) | 1-40 characters: letters, digits, spaces, `-`, `_`, `'` |
| `description` | shown by `list` and `show`, never sent to the model |
| `notes` | kept in the file (and in `show --json`), never sent to the model |
| `language` | `en`, `ko`, `jp`, `zh`, `es`; used only while the language setting is `auto` |
| `banned_phrases` | up to 12 phrases to avoid |
| `[identity] role`, `background` | who the agent is for this user |
| `[personality] traits`, `values` | up to 6 each |
| `[voice] tone`, `avoid_tone` | up to 6 words each |
| `[voice] formality`, `humor`, `verbosity`, `emoji`, `exclamation` | `formal/neutral/casual`, `none/light`, `concise/balanced/detailed`, `never/sparing/allowed`, `avoid/allowed` |
| `[address] user_title`, `self_reference` | for example `민열님` and `저` |
| `[korean] speech_level` | `hapsyo` (`하십시오체`), `haeyo` (`해요체`), `hae` (`해체`) |
| `[examples] greeting`, `lines` | one greeting, up to 3 sample lines |
| `[boundaries] always`, `never` | up to 8 each |

Unknown keys are refused by name. Values must be single lines. Text that looks like a role marker, an instruction override, or a claim to be human is refused (the check is conservative). The rendered persona is at most 4,000 characters.

## What happens when

| Situation | Result |
| --- | --- |
| You switch persona during a turn | The running turn keeps its prompt; the switch applies from the next turn |
| The selected persona is missing or invalid | The session uses `horon` and logs one warning |
| `/fork`, `/side`, a handoff | The child keeps the parent's persona |
| A `task` subagent or `swarm` worker | It gets the name only, not the voice section |
| Scheduled ambient runs and overnight coordinator sessions | The parent session's persona, in full (along with language and timezone); the advisor has its own prompt and carries no persona |
| `--language`, `[display] language` or `/language session` is set | That language wins over the persona's `language` |
| `run --system-prompt` replaces the whole prompt | No persona is applied |
| The session moves to another working directory while a `project:<id>` persona is selected | The selection now names `<id>` in the new directory; if that directory has none, `horon` applies with a warning |
| The daemon restarts | A session's own `/persona session` choice is dropped; the default applies |
| You edit a persona file by hand while the daemon runs | New sessions see it at once; running sessions at their next session boundary or after the next `/persona` change |

Design and code pointers: https://agent.horon.ai/reference/runtime/persona
