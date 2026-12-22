# Horon in GitHub Actions

`horon-ai/agent` is also a GitHub Action. It installs a release, runs one prompt against your model endpoint and hands the answer to the next step.

```yaml
name: Explain a failure
on: workflow_dispatch
permissions:
  contents: read
jobs:
  explain:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - id: agent
        uses: horon-ai/agent@v0.1.35
        with:
          prompt: Run the tests and explain the first failure in three sentences.
          base-url: https://llm.example.com/v1
          model: my-model
          api-key: ${{ secrets.LLM_API_KEY }}
      - env:
          ANSWER: ${{ steps.agent.outputs.response }}
        run: printf '%s\n' "$ANSWER"
```

It runs on Linux, macOS and Windows runners.

## Inputs

| Input | Meaning |
| --- | --- |
| `prompt` | Required. What the agent should do |
| `base-url`, `model` | Required. The endpoint with its version prefix, and a model id it serves |
| `type` | What the endpoint speaks, as in [providers.md](providers.md); default `openai-compatible` |
| `api-key` | The key; leave it out for an endpoint without one |
| `args` | More flags for `horon run`, one per line: `--max-time=600`, `--max-cost=2`, `--output-schema=@schema.json` ([cli.md](cli.md)) |
| `working-directory` | Where the agent works; default the workspace |
| `version` | The release to install. When empty, the tag the action is pinned to, or the latest release |

## Outputs

| Output | Meaning |
| --- | --- |
| `response` | The answer. It is also in the log and in the job summary |
| `session-id` | The session on the runner, for a later step that runs `horon --resume` |

The step fails when the run fails; `response` then holds the reason.

## Safety

- The agent can do what the job can do. Give the job only the `permissions` it needs, and do not run it with secrets on code from a fork (`pull_request_target` with a checkout of the pull request).
- Text from an issue or a pull request is data an outsider wrote. Pass it in `prompt`, never in a `run` script, and expect it to contain instructions of its own.
- The key is stored in a file only the runner's user reads. It is not in the environment of the commands the agent starts, but a command could still read that file.
