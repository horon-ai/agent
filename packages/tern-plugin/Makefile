.PHONY: check build test smoke sky

check: build test

sky:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -r "$$tmp"' EXIT; \
	rustc --edition 2024 -O -D warnings sky.rs -o "$$tmp/sky"; \
	"$$tmp/sky" > "$$tmp/sky-dots.css"; \
	cp "$$tmp/sky-dots.css" sky-dots.css

# Tern 1.0's generated recursive Awaitable<T> needs the classic Luau solver.
build:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -r "$$tmp"' EXIT; \
	tern plugin types "$$tmp"; \
	luau-lsp analyze --platform=standard --flag:LuauSolverV2=false --definitions="@tern=$$tmp/tern.d.luau" host.luau window.luau; \
	luau-compile --null host.luau window.luau; \
	shellcheck bin/* launch.sh acp.sh

test:
	python3 -B -m unittest discover -v -s tests

smoke:
	python3 -B tests/smoke.py
