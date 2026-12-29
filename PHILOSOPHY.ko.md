# horon agent 철학

언어: [English](PHILOSOPHY.md) | **한국어**

이 문서는 horon agent가 무엇을 위한 것인지, 코드가 이미 따르는 원칙이 무엇인지, omp2에서 무엇을 가져오고 무엇을 뺐는지 적습니다. 방향과 새 작업을 판정하는 기준을 말할 뿐 요구사항을 바꾸지 않습니다. 계약은 `AGENTS.md`이고 두 문서가 어긋나면 `AGENTS.md`가 우선합니다. 모든 주장에는 확인할 수 있는 파일, 이슈, 실행을 붙였습니다. 근거가 없는 문장은 측정이 아니라 결정입니다.

## horon이 무엇인가

두 모드를 동등하게 지원하는 하나의 에이전트입니다. 헤드리스 모드에서는 프로그램이 세션을 움직입니다. 일회성 명령(`run`), SDK용 로컬 소켓 harness API(`api-bridge`)를 둔 데몬(`serve`), 에디터용 stdio ACP(`acp`), 호스트 프로그램용 stdio JSONL RPC(`rpc`)가 여기에 속합니다. TUI 모드에서는 사람이 터미널에서 `horon-tui`로 세션을 움직입니다. 두 모드는 같은 데몬, 세션 저장소, 설정 위에서 같은 에이전트 루프(모델 호출, 도구, 세션, MCP)를 돌립니다. 모드는 반대편에 누가 있는지만 말하며, 어느 쪽도 다른 쪽의 축소판이 아닙니다. 두 모드는 한 릴리스 태그에서 나오는 두 바이너리로 배포됩니다. 모든 설치에 필요한 에이전트 바이너리 `horon-agent`와, `horon-agent-sdk`로 데몬을 구동하는 별도 선택 압축 파일인 TUI 바이너리 `horon-tui`입니다. 서버 코드도 Rust, TypeScript, Python SDK(`crates/agent-sdk`, `packages/sdk/typescript`, `packages/sdk/python`)로 같은 엔진을 쓸 수 있습니다.

## 코드가 이미 따르는 원칙

| # | 원칙 | 실제로 의미하는 것 | 확인할 곳 |
|---|---|---|---|
| 1 | 모든 칸에서 jcode를 이기고 회귀하지 않는다 | jcode가 가장 가까운 경쟁자입니다. horon은 모든 OS, 비교 벤치마크의 모든 칸에서 더 빠르고 더 작은 것을 목표로 합니다. 바닥은 기록된 기준선보다 느려지지 않는 것입니다. 최소–최대 구간이 겹치면 승리가 아니라 동률입니다 | `AGENTS.md`(고정 요구사항 3, 성능 목표), `packages/docs-site/reference/performance/benchmark.mdx`, `packages/docs-site/reference/performance/results.mdx` |
| 2 | 측정은 CI에서만 한다 | 성능은 GitHub Actions의 `compare` 스위트로 잽니다. 같은 잡이 `dev` 기준선과 후보를 함께 빌드합니다. 보고하는 모든 수치에 측정 구간과 표본 수를 붙입니다 | `AGENTS.md`(성능 목표), `.github/workflows/benchmark.yml` |
| 3 | 속도를 위해 내구성을 팔지 않는다 | 원본(이벤트 로그, blob, 로컬 상태, 런타임 저널)은 flush하고 파생 캐시는 다시 만듭니다. 그 이유로 jcode가 앞서는 칸은 숨기지 않고 구조적 차이로 보고합니다 | `AGENTS.md`(성능 목표, `[storage] sync`), `packages/docs-site/reference/protocol/session-store.mdx` |
| 4 | ACP v1과 v2를 모두 지원한다 | `initialize`에 양쪽이 지원하는 가장 높은 버전으로 답합니다. v2를 넣으면서 v1을 깨지 않습니다 | `AGENTS.md`(고정 요구사항 2), `packages/docs-site/reference/protocol/acp.mdx` |
| 5 | 모드는 둘, 엔진은 하나 | 헤드리스 모드와 TUI 모드는 같은 데몬과 세션을 움직입니다. 에이전트 바이너리의 의존성 그래프에는 터미널 스택이 없고, TUI 모드는 SDK 위의 별도 패키지로 같은 태그에서 릴리스됩니다 | `AGENTS.md`(Modes, binaries and release units, 고정 요구사항 1), `scripts/ci/check_headless_graph.py`, `packages/docs-site/reference/release/install.mdx` |
| 6 | SDK가 먼저다 | harness API가 엔진과 모든 클라이언트(TUI와 서버 코드 포함) 사이의 계약입니다 | `packages/docs-site/reference/protocol/harness-api.mdx`, `crates/agent-sdk` |
| 7 | 도구는 토큰을 쓴다 | `core` 프로필은 내장 도구에 모두 닿지만 자주 쓰는 도구만 매 요청에 싣고 나머지는 `toolbox`로 꺼냅니다. 스키마 바이트는 공짜가 아니라 예산입니다 | `AGENTS.md`(이 빌드가 무엇인가), `packages/docs-site/reference/runtime/tools.mdx` |
| 8 | 모델 경로는 하나 | `[providers.<name>] type`이 Chat Completions, OpenAI Responses, Anthropic Messages, Gemini generateContent 중 하나를 고릅니다. 공급자 런타임 하나가 엔드포인트로 직접 요청합니다. 외부 도구는 MCP와 사용자 설치 패키지(`packages/docs-site/ko/reference/runtime/packages.mdx`)로 받으며, 패키지는 모델 경로 밖의 별도 프로세스에서 실행합니다 | `AGENTS.ko.md`(이 빌드가 무엇인가) |
| 9 | 깨끗한 컷오버 | 자리를 잃은 표면은 별칭 뒤에 남기지 않고 모든 호출부를 옮긴 뒤 지웁니다. 홈 디렉터리는 호환 경로 없이 `~/.horon`으로 옮겼습니다 | 커밋 `738712a2`(#7), `d6a0f81b`(#9), `a3a70db7`(#88) |
| 10 | CI 경고 0 | 경고가 있는 실행은 끝난 것이 아닙니다. 원인을 고치고 숨기지 않습니다 | `AGENTS.md`(CI 경고), `scripts/ci/run_warnings.py` |

깨끗한 컷오버는 내부 잔재에만 적용합니다. ACP v1, harness API v1, v0.1.x가 저장한 세션 읽기는 사용자와의 약속이므로 v0.1.x 동안 유지합니다(이슈 #153).

## 새 작업의 판정 기준

다섯 질문에 모두 "예"일 때 맞는 제안입니다. `AGENTS.md`의 "Design principles" 절에 짧은 형태가 있습니다.

1. 요청당 토큰이나 턴당 CPU·fsync·메모리를 줄이거나, 측정을 더 정직하게 만듭니다.
2. CI `compare`나 구조 게이트로 잴 수 있습니다.
3. `horon-agent` 의존성 그래프와 바이너리를 키우지 않습니다.
4. ACP v1/v2, SDK, 저장된 세션을 깨지 않습니다.
5. 지운 표면을 다른 이름으로 되살리지 않습니다.

사용자 설치 패키지 구현은 3번 의존성 그래프 규칙에 한 가지 예외를 둡니다. 공용 데이터 계약 크레이트 `extension-types`(`crates/extension-types`, 패키지 `horon-agent-extension-types`)는 기존 워크스페이스 의존성만 쓰며, 작성자용 `horon-agent-extension-sdk`와 `horon-package-example`은 `horon-agent` 바이너리 그래프 밖에 남습니다. 패키지를 쓰지 않을 때의 성능과 바이너리 크기 기준선을 유지하고, 구조 성능 게이트의 `packages` 카운터(표면을 확장할 때는 바이너리 크기 검사 포함)를 지키며, ACP v1/v2, SDK, 저장 세션 호환성과 TUI 의존성 경계를 보존합니다.

## omp2에서 가져온 것

omp2는 훨씬 큰 제품입니다(도입 계획서 작성 시점에 Rust 약 117만 줄, 잠긴 패키지 1,361개. 그 계획서는 이 저장소 밖의 작업 파일이었으므로 두 수치는 어림값입니다). 아래 항목은 모두 위 기준으로 따져 골랐습니다. 표의 이슈는 모두 닫혔고, 각 행은 지금 코드가 하는 일을 적습니다.

| 아이디어 | horon이 하는 일 | 이슈 |
|---|---|---|
| 도구 스키마 세금 | 목 서버가 요청마다 본문 바이트, `tools` 바이트, 도구 개수를 기록하고 구조 게이트가 `core`의 `tools` 바이트 상한을 지킵니다(`scripts/perf/structural_budget.json`의 `prefix_tools_bytes_max`) | #147 |
| typed verdict | 모든 도구 결과가 텍스트와 함께 판정(ok, partial, truncated, withheld, rejected, failed, interrupted)을 가집니다. 모델에는 여전히 텍스트가 갑니다. 저장소, harness API, ACP, SDK 3종에 모두 들어갔고 단계마다 추가형으로 도입했습니다(`crates/tool-types/src/verdict.rs`) | #150 |
| 관대한 인자 수리와 기록 | 수리된 호출이 원본 인자와 변경 목록을 남기고, 도구별로 세고, SDK 이벤트로 내보냅니다. 새 flush는 없습니다(`crates/session-types/src/repair_record.rs`) | #151 |
| 저하 영수증 | 스키마를 줄이거나 요청 파라미터를 뺄 때마다 영수증(종류, 대상) 한 건을 남기고 SDK 이벤트로 내보냅니다. 저하가 없으면 바이트가 같습니다(`crates/harness-api-server/src/degradation_receipts.rs`) | #152 |
| 정직한 장부 | 지는 칸은 이유와 함께 결과에 남깁니다(`packages/docs-site/ko/reference/performance/results.mdx`). 호환 결정과 그것을 지키는 상한도 적어 둡니다(`packages/docs-site/ko/reference/architecture/crates.mdx`의 "증가 래칫") | #148, #153 |
| 경계의 타입 에러 | 공개 Rust SDK가 에러 enum을 반환하고 `horon-agent-sdk`가 `thiserror`를 직접 의존합니다(`crates/agent-sdk/src/errors.rs`) | #156 |
| 측정으로 정하는 도구 자리 | `core`는 `todo`를 포함한 열두 도구와 `toolbox`(`PATH`에 Python이 있으면 `eval`도)를 즉시 보내고, `session_search`와 `swarm`은 `core`(`crates/base/src/config/tool_surface.rs`의 `CORE_TOOLS`)에 속한 채 `toolbox` 뒤의 목록 단계에 둡니다. SDK 구동 세션은 `enabled` 목록에 이름을 넣지 않으면 `session_search`와 `swarm`을 끕니다 | #154, #155 |
| 원칙을 글로 남기기 | 이 문서와 `AGENTS.md`의 짧은 절 | #149 |

## 뺀 것과 이유

| 아이디어 | 이유 |
|---|---|
| 도구별 `family@rev` 버전과 `lift()` | 도구 스키마를 바꿀 계획이 없어 쓸 곳이 없고, #150은 기존 호출의 모델 쪽 바이트를 바꾸지 않습니다 |
| 강제 도구 호출 단계 | 턴마다 요청이 한 번 더 나가 원칙 1에 어긋납니다 |
| 인자 스트리밍 중 dry-run | 턴당 CPU가 늘고 `compare`로 이득을 보일 수 없습니다 |
| `report_issue` 도구 | 도구 자리 하나가 매 요청의 비용이 되고, 받는 쪽에 그 보고를 읽는 곳이 없습니다. 같은 필요는 수리 기록(#151)이 채웁니다 |
| KDL 모델 카탈로그 | omp2의 파서와 데이터 파일 약 123개는 설치 크기를 키웁니다. 모델 이름은 설정에 둡니다 |
| 프로세스 내 셸, `dyn` 장치 버스, 내장 Python 확장 | 에이전트 프로세스 안에서 코드를 불러옵니다. 사용자 설치 패키지는 별도 자식 프로세스에서 실행합니다(원칙 8) |
| `anyhow`·`SmallVec` 전면 교체 | 약 2,000곳을 고쳐도 측정되는 이득이 없습니다. 메모리 작업은 프로파일이 지목한 할당만 고칩니다 |
| 외부 계약의 컷오버 | 릴리스된 버전이 있습니다. ACP v1, harness API v1, 저장된 세션은 유지합니다 |

## 이 문서를 바꿀 때

`PHILOSOPHY.md`와 `PHILOSOPHY.ko.md`를 같은 커밋에서 같은 제목, 표, 링크로 고칩니다(`python3 scripts/ci/check_docs_pairs.py`가 검사합니다). 두 파일 모두 바이너리에 들어가지 않습니다. `crates/app-core/build.rs`가 바이너리에 넣는 것은 `docs/`뿐이므로(루트 `README.md`는 넣지 않습니다) 이 문서는 설치 크기를 늘리지 않습니다.
