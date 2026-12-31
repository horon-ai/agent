<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="packages/docs-site/images/reference/assets/hero-dark.png">
    <img src="packages/docs-site/images/reference/assets/hero-light.png" alt="Horon Agent. 하나의 엔진으로 두 가지 모드를 지원합니다." width="720">
  </picture>
</p>

<p align="center">
  <strong>에이전트는 하나, 동등한 모드는 둘. 프로그램이 움직이거나 사람이 터미널에서 직접 움직이며, 모델은 Chat Completions, Responses, Anthropic Messages, Gemini generateContent 중 한 방식으로 부른다.</strong>
</p>

<p align="center">
  Language: <a href="README.md">English</a> | <strong>한국어</strong>
</p>

<p align="center">
  <a href="https://github.com/horon-ai/agent/releases/latest"><img src="https://img.shields.io/github/v/release/horon-ai/agent?style=flat&amp;colorA=222222&amp;colorB=58A6FF" alt="최신 릴리스"></a>
  <a href="https://github.com/horon-ai/agent/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/horon-ai/agent/ci.yml?branch=main&amp;style=flat&amp;colorA=222222&amp;colorB=3FB950" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/horon-ai/agent?style=flat&amp;colorA=222222&amp;colorB=58A6FF" alt="라이선스: MIT"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-DEA584?style=flat&amp;colorA=222222&amp;logo=rust&amp;logoColor=white" alt="Rust"></a>
</p>

horon agent는 엔진 하나 위에 동등한 모드 두 개를 둔 에이전트다. 헤드리스 모드에서는 프로그램이 세션을 움직인다. 한 번만 실행하는 명령, SDK, ACP로 붙는 에디터, 표준 입출력 RPC를 쓰는 호스트 프로그램이 여기에 속한다. TUI 모드에서는 사람이 터미널 클라이언트 `horon-tui`로 직접 움직인다. 두 모드는 같은 데몬에 붙어 세션·도구·MCP 서버·설정을 함께 쓴다. 달라지는 것은 반대편에 누가 있느냐뿐이고, 어느 쪽도 다른 쪽의 축소판이 아니다.

모델은 프로파일의 `type`이 고르는 네 가지 방식(OpenAI Chat Completions, OpenAI Responses, Anthropic Messages, Gemini generateContent) 가운데 하나로 부른다. 공급자 런타임 하나가 설정된 엔드포인트로 직접 POST한다.

릴리스마다 같은 태그에서 빌드한 바이너리 두 개가 나온다. 에이전트 바이너리 `horon-agent`는 헤드리스 모드를 맡고 두 모드가 붙는 데몬을 돌리며, 전체 화면 터미널 UI를 그리지 않는다. TUI 바이너리 `horon-tui`는 에이전트 SDK 위에 만든 별도 패키지이고, 에이전트 옆에 자체 압축 파일로 나온다.

| 모드 | 누가 움직이나 | 진입 명령 |
| --- | --- | --- |
| 헤드리스 | 프로그램 | `run`, `serve`, `api-bridge`, `acp`, `rpc` |
| TUI | 터미널 앞의 사람 | 인자 없는 `horon`(자기 프로세스를 `horon-tui`로 넘긴다) |

## 숫자

![벤치마크 요약: horon 대 도구 일곱 개](packages/docs-site/images/reference/performance/charts/00-summary.ko.svg)

- 이벤트 10만 개 세션의 이력 페이지 한 장은 62,169,922 B 대신 18,554 B를 읽고, 26.2 s 대신 5.9 ms가 걸린다. 200 MiB 소스 해시의 최고 할당은 268,435,520 B 대신 65,600 B다.
- jcode와 다른 도구 여섯 개를 비교한 값은 [벤치마크](#벤치마크)의 자동 생성 표에 있다. 수치는 개발자 기계가 아니라 GitHub Actions 실행에서 나온다.

![세션 저장소: 요청 하나의 이전과 이후](packages/docs-site/images/reference/performance/charts/record-01-session-store.ko.svg)

위 수치는 모두 측정값이며 실행 기록은 [agent.horon.ai/ko/reference/performance/results](https://agent.horon.ai/ko/reference/performance/results)에, 방법과 한계는 [agent.horon.ai/ko/reference/performance/benchmark](https://agent.horon.ai/ko/reference/performance/benchmark)에 있다. [설치](#설치)는 명령 한 줄로 끝난다.

## 설치

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.ps1 | iex
```

**컨테이너 (Linux, amd64·arm64)**

```sh
docker run --rm ghcr.io/horon-ai/agent:latest --version
```

**소스에서 빌드** (Rust 1.99 이상, edition 2024)

```sh
cargo build --release -p horon-agent
./target/release/horon-agent --version
```

설치 스크립트는 릴리스 압축 파일과 `SHA256SUMS`를 함께 받아 `horon install-release`에 넘긴다. 이 명령이 체크섬을 확인하고, 바뀌지 않는 버전 디렉터리를 만든 뒤 `stable`·`current` 링크를 바꾼다. 같은 버전 디렉터리에 다른 바이트가 이미 있으면 덮어쓰지 않고 거부한다([자세히](https://agent.horon.ai/ko/reference/release/install)).

설치 스크립트가 만드는 실행 이름은 셋이다. 이 문서의 모든 예제가 쓰는 `horon`, 같은 명령을 짧게 부르는 `hrn`, 실행 파일 자체의 이름인 `horon-agent`다. 셋 다 같은 파일을 가리킨다. 데이터는 `~/.horon`에 두고 `HORON_HOME`으로 바꿀 수 있으며, v0.1.1까지의 릴리스는 `~/.horon-agent`를 쓴다.

릴리스 자산은 Linux(x86_64, aarch64), macOS(aarch64, x86_64), Windows(x86_64, aarch64), FreeBSD(x86_64)를 담는다.

터미널에서 처음 설치하면 마지막에 `horon setup`이 실행된다. 대화형 클라이언트, 모델 프로바이더, git, `eval`용 Python 3.10 이상, Linux 데스크톱의 클립보드 도구를 확인하고, 빠진 패키지는 한 번 확인을 받은 뒤 Homebrew, apt-get, dnf, pacman, zypper, apk, pkg, winget, Scoop 중 쓸 수 있는 것으로 설치한다. `HORON_NO_SETUP=1`이면 건너뛴다. 언제든 `horon setup`으로 다시 실행할 수 있고, `horon setup --check`는 확인만 한다.

## 빠른 시작

에이전트가 쓸 엔드포인트를 정한다. 방식은 프로파일의 `type`이 고르며, 아래는 키가 필요 없는 로컬 Chat Completions 서버 예시다.

```toml
# ~/.horon/config.toml
[provider]
default_provider = "local"

[providers.local]
type = "openai-compatible"
base_url = "http://127.0.0.1:11434/v1"
auth = "none"
default_model = "my-model"
```

호스팅 엔드포인트라면 대신 `auth = "bearer"`와 `api_key_env = "MY_API_KEY"`를 쓴다. 그다음 준비 상태를 확인하고 한 턴을 돌린다.

```sh
horon provider current --json   # 프로파일이 정해지면 "ready": true
horon run "summarize this repo"
```

<p align="center">
  <img src="packages/docs-site/images/reference/assets/terminal-run.svg" alt="터미널 기록: provider current가 ready를 보고하고, horon run이 ls 도구 호출을 실행한 뒤 모델이 mock-ok로 답한다" width="860">
</p>

<sub>`dev` 빌드를 저장소의 결정적 모의 모델 서버(`scripts/perf/mock_llm_server.py`)에 붙여 격리된 홈 디렉터리에서 실제로 실행해 얻은 출력이다. 모델 응답은 모의 서버의 고정 문구다.</sub>

프로파일을 정하지 않으면 모델 호출은 네트워크에 닿기 전에 멈추고 빠진 `[providers.<name>]` 표를 알려 준다. `headers`, `extra_body`, `context_window`와 `openrouter`·`zai`·`kimi`·`ollama` 같은 내장 프로파일까지 모든 키는 [agent.horon.ai/ko/reference/provider/model](https://agent.horon.ai/ko/reference/provider/model)에 있다.

이름 있는 프로파일에 `stream_first_event_timeout_secs`와 `stream_idle_timeout_secs`를 두면 첫 응답과 응답 도중 대기 시간을 따로 제한할 수 있다.
`max_in_flight_requests`를 지정하면 같은 프로파일을 쓰는 여러 세션의 동시 요청 수를 제한할 수 있다.
터미널의 `/modelpreset`이나 실행할 때의 `--model-preset <이름>`으로 이름을 붙인 [모델 프리셋](https://agent.horon.ai/ko/reference/provider/model#세션-모델-프리셋)을 골라 주 모델과 추론 강도, 하위 에이전트별 설정을 함께 바꾼다.
`horon --isolated-profile <name>`으로 설정, 세션, 인증 자료, 데몬 소켓을 격리된 로컬 프로필에 둘 수 있다([설치 문서](https://agent.horon.ai/ko/reference/release/install#런처-별칭-horon-hrn)).

## 실행 방법

인자 없는 `horon`만 TUI 모드를 열고, 아래 하위 명령은 모두 헤드리스 모드다. `horon repl`은 전체 화면 클라이언트 없이 쓰려는 사람을 위해 에이전트 바이너리가 직접 제공하는 단순한 줄 단위 입력 프롬프트다.

| 명령 | 하는 일 |
| --- | --- |
| `horon`(하위 명령 없음) | 먼저 터미널 인계 조건을 확인하고, 모두 맞으면 필요 시 서버를 띄운 뒤 형제 파일 `horon-tui`로 자기 프로세스를 넘긴다. 키 바인딩, 사용자 파일, 설정 화면이 있다([문서](https://agent.horon.ai/ko/reference/runtime/tui)). 파이프, `HORON_NO_TUI=1`, 형제 파일 부재 중 하나면 데몬을 띄우지 않고 조건과 해결책(설치 안내는 형제 파일 부재 시에만)을 출력한 뒤 종료 코드 `1`로 끝난다. |
| `horon run "<메시지>"` | 메시지 하나를 보내고, 턴이 끝날 때까지 도구를 실행한 뒤 종료한다. `--thinking`과 `--service-tier`로 [모델 옵션](https://agent.horon.ai/ko/reference/provider/model#설정)을 지정한다. `--no-pty`로 셸 도구에 파이프를 쓰며 `--no-session`으로 실행을 메모리에만 두고, `--add-dir <path>`(반복 가능)로 추가 워크스페이스 디렉터리를 세션 컨텍스트에 올리고, [`--max-time`](https://agent.horon.ai/ko/reference/runtime/turns#실행-시간-제한)으로 실행 시간을 제한하며 `--warn-cost`와 `--max-cost`로 추정 비용을 감시한다. |
| `horon repl` | 전체 화면 클라이언트 없이 터미널에서 한 줄씩 입력한다. |
| `horon serve` | 유닉스 소켓(`HORON_AGENT_SOCKET`)에서 도는 백그라운드 에이전트 데몬. |
| `horon api-bridge` | SDK 클라이언트용 하네스 API 로컬 소켓(`HORON_AGENT_API_SOCKET`). Unix 소켓이거나 Windows의 네임드 파이프다. `--api-bind IP:PORT`를 주면 베어러 자격 증명을 요구하는 TCP 리스너도 함께 연다. |
| `horon api-credentials issue\|rotate\|revoke\|list` | TCP로 노출한 하네스 API가 받는 베어러 토큰을 발급·회전·폐기·조회한다. 토큰은 한 번만 출력된다([문서](https://agent.horon.ai/ko/reference/protocol/harness-api)). |
| `horon acp` | 에디터용 표준 입출력 ACP v1·v2 어댑터. |
| Tern 안의 `horon` | 플러그인이나 Python 없이 Tern의 네이티브 구조화 채팅을 자동으로 연다. `horon install-release`와 `horon update`가 Tern의 `settings.json`에 `horon`을 등록하며, 터미널 화면에 머무르려면 `HORON_NO_TERN=1`을 설정하거나 `tern plain horon`을 실행한다. 선택 설치인 [Tern 플러그인](packages/tern-plugin/README.ko.md)은 horon.ai 부엉이 눈 탭 아이콘, 도트 새벽 화면, 명령 팔레트 바로가기, Magpie 할당량 위젯을 더한다. |
| `horon stats --from 2026-11-01 --through 2026-11-21` | 저장한 토큰 사용량을 UTC 날짜, 제공자와 모델별로 표시한다. `--json`으로 구조화된 결과를 받고, 터미널 클라이언트에서는 `/stats`로 연결된 세션의 사용량을 본다. |
| `horon persona list\|show\|use\|new\|set\|delete\|reset\|validate` | 에이전트의 이름과 말투인 페르소나를 관리한다. `horon run --persona <선택자>`는 실행 한 번에만 쓴다([문서](https://agent.horon.ai/ko/reference/runtime/persona)). |
| `horon config show` / `horon config check` | `show`는 읽기 전용으로 유효 설정과 출처(default, file, env, cli)를 표시하며 자격 증명은 표시하지 않는다(`--json` 지원). `check`는 시작 때 쓰는 로더로 `config.toml`을 검증해(레거시 `swarm_spawn_mode` 1회 마이그레이션 적용) 잘못된 TOML, 알 수 없는 키, 미등록 `[provider] default_provider`를 거부하고 잘못된 항목을 알리며 종료 코드 `1`로 끝난다. |
| `horon rpc` | 프로세스를 직접 소유한 호스트 프로그램용 표준 입출력 JSONL RPC 어댑터. 표준 입력으로 한 줄에 JSON 명령 하나, 표준 출력으로 한 줄에 프레임 하나를 주고받는다([문서](https://agent.horon.ai/ko/reference/protocol/rpc)). `--mode rpc`도 같은 어댑터를 고른다. |
| `horon completions <bash\|zsh\|fish>` | 데몬을 시작하지 않고 셸 자동완성 스크립트를 출력한다. |
| `horon stream-rules [TEXT]` | 스트림 규칙을 검사하고 모델 답변 예시에 맞는 규칙을 오프라인에서 확인한다. |
| `horon tokens [TEXT]` | UTF-8 텍스트를 인자나 표준 입력으로 받거나 `--file`에서 읽어 오프라인으로 토큰 수를 추정한다. `--model`로 알려진 토크나이저 계열을 고르며 기본 추정 방식을 사용하면 결과에 표시한다. |
| `horon session cache [--apply] [--json]` | 실행 중인 에이전트가 소유하지 않은 세션의 재생성 가능한 캐시 파일과 크기를 나열한다. `--apply` 전에는 아무것도 쓰지 않으며 원본 로그, 블롭, 런타임 저널은 건드리지 않는다. |
| `horon agents` | 세션을 시작하지 않고 하위 에이전트 역할의 출처, 실제로 적용될 모델과 추론 강도, 도구를 나열한다. `create`, `edit`, `rename`, `delete`, `reset`, `set`으로 역할을 관리한다. |
| `horon provider status [--json]` | 설정된 프로파일마다 자격 증명 출처와 로컬 상태(`authenticated`, `unauthenticated`, `unknown`)를 표시한다. 자격 증명 값은 출력하지 않고 제공자에도 접속하지 않는다. |
| `horon skills list [--json]`, `horon skills install <출처> --approve` | 스킬을 설치한 출처와 커밋과 함께 나열하거나, 관리 스킬 설치기로 https, ssh, file 출처나 로컬 폴더에서 설치한다. 로컬 폴더는 git 저장소가 아니어도 된다. `[tools] managed_skills = true`가 필요하다. |
| `horon provider failover [--json]` | 재시도 예산, 기본 프로파일이 처리하지 못한 프롬프트가 다른 프로파일로 넘어가는지, 그리고 다른 프로파일을 시도 순서대로 보여 준다. 제외된 프로파일에는 이유를 붙인다. 읽기 전용이며 모델 요청, 선택 변경, 자격 증명 출력이 없다. |
| `horon compact-text <FILE\|->` | UTF-8 텍스트 파일(또는 표준 입력, 48 KiB 이하)을 요약해 표준 출력에 내고 생략한 항목을 표준 오류에 나열한다. 원본은 고치지 않는다. `--max-tokens`로 요약 길이를 제한한다. |
| `horon cloud doctor [--host <별칭>]` | 세션을 옮기기 전에 SSH 호스트에 접속할 수 있고 `cloud move`를 지원하는 horon-agent가 있는지 확인한다. 다음 조치와 함께 `ready`, `unreachable`, `incompatible` 중 한 줄을 표시하고 세션 데이터는 보내지 않으며 준비되지 않았으면 0이 아닌 코드로 종료한다. |
| `horon changelog [VERSION] [--json]` | VERSION(기본값은 실행 중인 릴리스)의 공개된 릴리스 노트를 업데이트나 설치 없이 표시한다. 노트를 읽지 못하면 버전과 릴리스 페이지를 대신 표시한다. 노트의 제어 문자는 제거한다. |
| `horon package install\|list\|verify\|invoke\|disable\|enable\|remove` | 확장과 플러그인을 관리하고 호환되는 pi 스크립트를 설치하며 패키지 명령을 별도 자식 프로세스에서 실행한다([문서](https://agent.horon.ai/ko/reference/runtime/packages)). |
| `horon memory migrate [--dry-run]` | 위키 이전 `memory/*.json` 파일을 사용자별 마크다운 위키로 가져오고, 기록한 페이지와 건너뛴 페이지를 보고한다. 멱등이며 JSON 원본은 수정하지 않는다([문서](https://agent.horon.ai/ko/reference/runtime/memory#json에서-마이그레이션)). |
| `horon memory export <출력경로> [--scope ...]` | 저장된 기억 항목을 로컬 파일로 내보내고, 내보낸 필드의 자격 증명을 마스킹하며 소유자 전용 권한(`0o600`, `O_NOFOLLOW`)으로 저장한다([문서](https://agent.horon.ai/ko/reference/runtime/memory#기억-항목-내보내기)). |
| `horon volume export\|import\|quiesce\|resume\|key\|delete-user\|deletion-status` | 사용자 볼륨 하나의 기억 페이지를 백업·복원하고, 볼륨을 스냅숏 전에 동결하거나 삭제한다. `export`는 기억 페이지와 메타데이터·manifest 파일을 tar로 쓰며 세션과 설정은 넣지 않고, `import`는 새 빈 홈에 검증해 풀고 인덱스를 다시 만들며, `quiesce`는 스냅숏 전에 체크포인트하고 쓰기를 막고 `resume`은 그 펜스를 풀며, `delete-user`는 영속 삭제 단계를 돌려 모든 단계가 끝난 뒤에만 `deleted`를 보고한다([문서](https://agent.horon.ai/ko/reference/runtime/memory#볼륨-내보내기-가져오기-삭제)). |
| `horon images --session <id> [--json] [--copy <번호> <대상>]` | 세션이 생성한 이미지를 그 세션에 저장된 `generate_image` 결과에서 읽어 나열한다. `generated-images/` 바로 아래의 일반 파일만 나열하며, 그 밖의 경로, 심볼릭 링크, 없는 파일은 거부로 표시하고 복사할 수 없다. `--copy`는 이미지 하나를 새 로컬 파일로 쓰며 덮어쓰지 않는다. 업로드는 하지 않는다. |

`horon run --wait-async "<메시지>"`는 그 실행이 시작한 작업을 기다리고 각 작업의 최종 상태를 한 번씩 표시한다. `--max-time`은 응답과 작업 대기를 합친 시간을 제한한다. 시간을 넘기면 확인한 작업 상태를 표시하고 0이 아닌 코드로 종료한다.

`horon run --system-template <FILE>`은 텍스트 템플릿을 한 번 렌더링해 그 실행의 시스템 프롬프트로 쓴다. 변수는 `{{cwd}}`, `{{date}}`, `{{model}}`이며 치환된 값은 다시 해석하지 않는다. 모르는 변수, 닫히지 않은 `{{`, 16 KiB를 넘는 템플릿은 모델 요청 전에 거절한다.

`horon run --no-session "<메시지>"`는 실행을 메모리에만 둔다. `$HORON_HOME` 아래에 세션 로그, 체크포인트, 카탈로그 행, 실행 저널을 쓰지 않으므로 실행 뒤에 이어가거나 복구할 수 없고, 실패한 실행도 흔적을 남기지 않는다. `--json`과 `--ndjson` 출력의 세션 ID는 저장된 세션을 가리키지 않는다. 로그와 사용량 기록 같은 세션 밖 상태는 평소처럼 기록한다. 저장된 세션이 필요한 `--resume`, `--continue`, `--goal`과는 함께 쓸 수 없다. `todo`처럼 세션별 파일을 따로 쓰는 도구는 이 보장에 포함되지 않는다.

`horon run --warn-cost <USD>`는 실행의 추정 비용이 그 금액에 닿으면 표준 오류에 경고를 한 번 표시한다. `--max-cost <USD>`는 가격이 등록되지 않은 원격 경로(`auth = "none"`을 포함한 비로컬 `base_url`)를 요청 전에 종료 코드 `1`로 거부하고, 명시적 로컬 엔드포인트(루프백·사설·링크 로컬 대역, `localhost`, `.local`, `.lan`, `host.docker.internal`)의 미가격 모델은 표준 오류 경고와 함께 실행하며 미가격 사용량을 상한 없이 따로 보고한다. 가격이 있는 경로에서는 추정 비용이 상한에 닿은 뒤 새 모델 요청을 보내지 않고 비용 상한 오류로 끝난다. 추정은 응답이 보고한 토큰과 가격 카탈로그로 계산하며, 이미 보낸 요청은 끝까지 처리해 합산하므로 처리 중이던 만큼 상한을 넘을 수 있다. 같은 프로세스가 소유한 자식 에이전트도 같은 실행에 합산한다. 두 옵션이 없으면 요청은 달라지지 않는다. (`horon run`은 가드레일·`length`·빈 응답 턴을 종료 코드 `1`로 실패시키며 `auto_poke` 기본 상한은 `6`회다. [턴 레퍼런스](https://agent.horon.ai/ko/reference/runtime/turns#비정상-종료-자동-재촉-상한-비용-상한) 참고.)

`horon run --role plan=<모델>`, `--prewalk <모델|role:<이름>>`, `--no-prewalk`는 `config.toml`을 건드리지 않고 그 한 번의 실행에만 모델 역할과 `[prewalk]` 핸드오프를 바꾼다. 모르는 역할, 빈 모델, 활성 프로파일이 나열하지 않는 모델은 요청을 보내기 전에 실패하고, `--no-prewalk`는 `[prewalk]`와 `--prewalk` 모두보다 우선한다([문서](https://agent.horon.ai/ko/reference/provider/model#실행-한-번의-역할프리워크-덮어쓰기)).

`horon run --config overlay.toml "<메시지>"`는 그 실행 한 번에 한해 `config.toml` 위에 TOML 파일을 겹쳐 적용한다. 여러 번 쓸 수 있고, 뒤의 파일이 키 단위로 이기며, 적지 않은 키는 그대로 이어받고 표는 키별로 합쳐진다. 파싱할 수 없는 파일은 자기 이름을 알리고, 합친 결과는 공급자를 쓰기 전에 검증한다.

`horon run --system-prompt <텍스트|@파일>`은 그 실행의 시스템 프롬프트를 바꾸고, `--append-system-prompt <텍스트|@파일>`은 조립된 프롬프트 뒤에 최대 16 KiB를 덧붙인다. 도구 정의는 어느 쪽이든 그대로 전달되고, 덧붙이면 기본 프롬프트가 그대로 남으며, 어느 플래그도 다른 세션이나 기본 실행에는 영향을 주지 않는다.

`horon run --output-schema <스키마|@파일> "<메시지>"`는 JSON 스키마에 맞는 JSON 값만 출력한다. 값이 맞지 않으면 모델이 검증 오류를 받고 세 번 더 시도하며, 끝내 맞지 않으면 종료 코드 `1`로 끝난다.

`horon run --plan --approve-plan "<메시지>"`는 모델이 제출한 계획을 답을 기다리지 않고 승인한다. 그러면 실행은 평소 승인 정책 아래에서 설정된 실행 모델(`[prewalk]`)로 이어진다. `--plan`이 있어야 한다.

`horon run --approval write|all "<메시지>"`는 그 실행 한 번에 한해 파일을 바꾸는 호출(`write`) 또는 읽기 전용이 아닌 모든 호출(`all`) 전에 승인을 요청한다. 승인 수준을 높이기만 하고 설정된 더 엄격한 모드는 낮추지 않으며, 다른 세션은 자기 설정을 유지한다.

`horon acp`는 `initialize`에 양쪽이 지원하는 가장 높은 프로토콜 버전으로 답하므로 v1 클라이언트와 v2 클라이언트가 모두 붙는다.

### 터미널 클라이언트

`horon-tui`가 TUI 모드다. 거슬러 읽을 수 있고 모델의 마크다운을 렌더링하는 대화 기록 창, 여덟 행까지 자라는 여러 줄 편집기, 도구 호출을 붙잡고 `y`, `a`, `n`, `esc`를 받는 승인 프롬프트, 모델·세션 선택 목록, `/settings` 뒤에 있는 설정 화면을 제공한다. 별도 패키지(`crates/tui`)이고 `horon-agent-sdk`로 만들어 다른 클라이언트와 같은 데몬·세션에 붙는다. 그래서 터미널 라이브러리가 에이전트 바이너리에 들어가지 않는다.

터미널에서 `horon`, `hrn`, `horon-agent`를 인자 없이 실행하면 시작한다. 데몬을 띄우기 전에 먼저 조건 셋을 확인한다. 표준 입력과 표준 출력이 모두 터미널이고, `HORON_NO_TUI`가 설정되지 않았고, 실행 중인 파일 옆에 `horon-tui`가 있어야 한다. 셋이 모두 맞을 때만 서버가 없으면 띄운 뒤 자기 프로세스를 `horon-tui`로 넘기며 작업 디렉터리와 `--resume <id>` 세션 번호를 전달한다(인자 없는 `--resume`은 그 디렉터리의 세션 목록을 클라이언트에서 연다). 조건이 맞지 않으면 데몬을 띄우지 않고 어떤 조건인지와 해결 방법(설치 안내는 `horon-tui` 부재 시에만)을 출력한 뒤 종료 코드 `1`로 끝난다. 그래서 스크립트와 CI에서 클라이언트나 잔여 데몬 없이 이유를 받는다.

현재 작업 디렉터리에서 가장 최근에 활동한 저장 세션을 다시 열려면 `horon --continue`를 실행한다. 특정 세션을 고르려면 `--resume <id>`를, 이 디렉터리의 메인 세션 중에서 고르려면 인자 없는 `horon --resume`을 사용한다(파이프에서는 전체 목록을 출력한다). 클라이언트를 나가면 있던 세션의 `horon --resume <id>` 명령을 출력한다.

일반 Orca 터미널에서 `horon`을 실행하면 지원되는 창에 상태를 자동 보고한다. [선택 설치인 Orca 플러그인](packages/orca-plugin/README.ko.md)은 명령 팔레트 바로가기만 추가한다. 두 방식 모두 Orca의 기본 채팅이나 세션 기록을 추가하지 않는다. Paseo가 이미 설정된 컴퓨터에서는 [릴리스 설치 시 Horon을 사용자 지정 ACP 제공자로 등록할 수 있다](packages/paseo-plugin/README.ko.md).

`horon --goal "Ship a fix" --goal-budget 1200`으로 새 세션에 목표와 토큰 예산을 설정할 수 있다.

`horon --plan`으로 새 터미널 세션을 읽기 전용 플랜 모드로 열 수 있고, `horon run --plan "<메시지>"`로 계획만 세우는 한 번 실행도 돌릴 수 있다. `[tools] plan_mode = true`가 필요하며 `--resume`, `--continue`와 함께 쓸 수 없고, 조건이 맞지 않으면 모델 요청 전에 실패한다. `/plan approve`로 읽기 전용 상태를 끝낸다.

추가 워크스페이스 디렉터리를 함께 열어 세션을 시작하려면 `horon --add-dir <path>`(반복 가능)를 쓴다. 각 경로는 실제 존재하는 디렉터리로 해석하고, 같은 디렉터리를 다른 표기로 다시 넘겨도 하나로 합치며, 목록은 세션 컨텍스트에 들어가고 세션과 함께 저장된다. 클라이언트에서는 `/dirs`로 목록을 보고 `/dirs add <path>`나 `/dirs remove <path>`로 바꾸며, 목록에서 빼도 디렉터리 자체는 건드리지 않는다. 목록에 오른 루트는 워크스페이스 컨텍스트일 뿐 승인 허용은 아니다.

설치 스크립트는 에이전트 압축 파일 옆에서 `horon-tui-<플랫폼 접미사>.tar.gz`도 받아 `SHA256SUMS`로 검증한다. 이 압축 파일은 선택 사항이다. 배포가 올리지 않았거나, 다이제스트가 맞지 않거나, 소스 빌드이거나, FreeBSD이면 경고 한 줄을 남기고 에이전트만 설치하거나 그대로 둔다. 사용자 파일은 `$HORON_HOME/tui.toml`, `themes/<이름>.json`, `keybindings.toml`, `commands/<이름>.md`, 프로젝트의 `.horon/commands/<이름>.md`이고 모든 키는 [agent.horon.ai/ko/reference/runtime/tui](https://agent.horon.ai/ko/reference/runtime/tui)에 있다.

### 에디터 (ACP)

`horon`(또는 `horon-agent`)을 인자 `acp`와 함께 외부 에이전트로 등록한다. Zed(`settings.json`) 예시다.

```json
{
  "agent_servers": {
    "horon agent": {
      "type": "custom",
      "command": "/absolute/path/to/horon",
      "args": ["acp"]
    }
  }
}
```

JetBrains와 다른 ACP 클라이언트도 같은 두 값을 받는다. 표준 입출력 계약과 v2의 차이는 [agent.horon.ai/ko/reference/protocol/acp](https://agent.horon.ai/ko/reference/protocol/acp)에 있다.

### 호스트 프로그램 (RPC)

프로세스를 직접 소유한 프로그램은 터미널을 넘겨받는 대신 에이전트를 직접 구동할 수 있다. `horon rpc` 또는 `horon --mode rpc`는 표준 입력에서 한 줄에 JSON 명령 하나를 읽고 표준 출력으로 한 줄에 프레임 하나를 쓴다. 스트리밍 턴, 취소, 세션 제어를 지원하고, 호스트가 둘 다 넘기면 서브커맨드가 이긴다. 표준 출력에는 프레임만 나가고 진단은 표준 오류로 가며, 표준 입력을 닫으면 프로세스가 끝난다. 이 모드는 프로토콜 버전 1을 쓰므로 1 MiB를 넘는 프레임은 쪼개지 않고 오류가 된다. 터미널 클라이언트도 ACP도 아니다. `horon-tui`는 하네스 API로 붙고, RPC는 ACP를 쓸 수 없는 호스트를 받는다([문서](https://agent.horon.ai/ko/reference/protocol/rpc)).

### SDK

| 언어 | 패키지 이름 | 위치 |
| --- | --- | --- |
| TypeScript | `@horon-ai/agent-sdk` | [`packages/sdk/typescript`](packages/sdk/typescript) |
| Python | `horon-agent-sdk` | [`packages/sdk/python`](packages/sdk/python) |

둘 다 `api-bridge` 소켓으로 하네스 API(프로토콜 v1)를 쓰고 `launch()`로 자체 데몬을 띄울 수 있다. 아직 어느 패키지도 npm이나 PyPI에 올라 있지 않으므로 소스 체크아웃에서 설치한다. 단계는 각 SDK README에 있다.

## 기능

<details>
<summary>기능 전체</summary>

| 기능 | 설명 |
| --- | --- |
| 기본으로 모든 내장 도구 | core 세션은 내장 도구에 모두 닿는다. 자주 쓰는 열두 개(`read`, `write`, `edit`, `apply_patch`, `bash`, `ls`, `agentgrep`, `todo`, `task`, `wait`, `web_search`, `webfetch`)와 `toolbox`, 그리고 `PATH`에 Python이 있으면 `eval`을 처음부터 보내고, 나머지는 시스템 프롬프트에 이름만 적어 `toolbox`로 부르게 하므로 첫 요청이 작다. 스위치를 `false`로 두면 도구가 빠진다. 프로필은 `core`(기본), `full`, `acp`, `minimal`, `none`이다([문서](https://agent.horon.ai/ko/reference/runtime/tools)). |
| 추가만 하는 세션 | 이력은 `<홈>/sessions/<id>/events.jsonl` 이벤트 로그이고, 큰 페이로드는 내용 주소 blob에 둔다. 보관, 압축, 되감기는 기록을 덧붙일 뿐 원본을 지우지 않는다. `horon session` 하위 명령이 그 저장소를 조회·점검·내보내기·가져오기·이전·복구·보관·복원하고, 파괴적인 명령은 `delete <id> --yes` 하나뿐이며 실행 중인 데몬이 열고 있는 세션은 거부한다([문서](https://agent.horon.ai/ko/reference/protocol/session-store)). |
| 편집 안전 장치 | 저널이 파일 편집의 `undo`를 받쳐 주고, `redo`는 기본으로 켜져 있으며, `edit`은 기본으로 hashline 앵커를 받는다(`[tools] edit_mode`)([문서](https://agent.horon.ai/ko/reference/runtime/tools)). |
| 목표 예산 | 이어 가는 목표에 `budget_tokens`를 둘 수 있다. 세션 지출이 그 값에 닿으면 목표가 `budget_limited`가 되고, 지금까지의 결과를 기록하라고 모델에 알리는 마무리 턴을 한 번 준 뒤 멈춘다. 예산을 올리고 목표를 `active`로 되돌리는 일은 운영자가 정한다([문서](https://agent.horon.ai/ko/reference/runtime/turns)). |
| MCP와 스킬 | `horon mcp`가 설정된 MCP 서버를 나열하고 원격 서버의 OAuth 자격 증명을 관리한다. 스킬은 `skill://`로 읽고 `manage_skill`로 관리한다. |
| 무인 실행 | 턴 복구, 영속 대기 입력을 다루는 `horon runtime-state`, 사람을 기다리다 멈춘 실행에 사람의 판정을 기록하는 `horon approvals`가 사람이 자리에 없는 실행을 받친다([문서](https://agent.horon.ai/ko/reference/safety/safety)). |
| 에이전트 간 메시지 | 기본으로 켜진 `irc` 메일박스 버스(`[tools] irc = false`로 끈다)로 한 데몬 안의 에이전트가 `send`, `wait`, `inbox`, `list`를 쓴다([문서](https://agent.horon.ai/ko/reference/runtime/irc)). |
| 페르소나 | 검증된 TOML 파일로 에이전트에 다른 이름과 말투(어조, 길이, 한국어 높임 등급, 사용자 호칭)를 준다. `horon persona`, TUI의 `/persona`, `run --persona`로 다룬다. 페르소나는 산문만 바꾸고 도구, 권한, 안전 규칙은 바꾸지 않으며, 기본 `horon`은 프롬프트를 그대로 둔다([문서](https://agent.horon.ai/ko/reference/runtime/persona)). |
| 네이티브 Tern 채팅 | Tern 안에서 `horon`이나 `horon-tui`를 실행하면 플러그인이나 Python 없이 네이티브 구조화 채팅이 자동으로 열리며, TUI와 ACP가 전체 `/` 명령 목록을 공유한다(`HORON_NO_TERN=1`이나 `tern plain horon`으로 터미널 모드 유지)([문서](https://agent.horon.ai/ko/reference/protocol/acp#tern의-하위-작업-표시)). |
| 사용자 설치 패키지 | `horon package`로 네이티브 실행 파일, Node.js 스크립트, 호환 pi 확장(설치 시 번들링 후 감독 대상 Node 자식 안의 QuickJS에서 실행)을 SHA-256 검증과 별도 자식 프로세스로 관리한다([문서](https://agent.horon.ai/ko/reference/runtime/packages)). |
| 다른 에이전트 규칙·설정 호환 | `.horon/rules`, `.agents/rules`, `RULES.md`(`rule://`)와 선택적 외부 규칙 파일(`[features] foreign_rules`), Claude/Codex 형식의 MCP 설정(`mcpServers`)을 함께 읽는다([문서](https://agent.horon.ai/ko/reference/runtime/prompt)). |
| 앰비언트 일일 예산과 자동 리뷰 | 백그라운드 앰비언트 주기에 일일 토큰·실행 예산을 적용하고, 대화형 `/loop`·`/review`와 함께 자동 리뷰 패스를 지원한다([문서](https://agent.horon.ai/ko/reference/runtime/turns)). |
| 재시작 유지 세션 상태와 분기 상속 | 세션 설정, 활성 모델·추론 강도, 추가 디렉터리, 분기 계보가 데몬 재시작 뒤에도 유지되며 세션을 분기할 때 이어진다([문서](https://agent.horon.ai/ko/reference/protocol/session-store)). |
| GitHub Action | `uses: horon-ai/agent@<태그>`가 리눅스, macOS, Windows 워크플로에서 프롬프트를 실행하고 답을 출력값으로 돌려준다([문서](docs/github-action.md)). |
| 브라우저 | `browser`가 설치된 Chromium 계열 브라우저를 전용 프로필로 다룬다. 페이지를 텍스트로 읽고, 클릭하고 입력하며, 페이지 오류를 알리고 화면을 찍는다. `bash`처럼 승인을 묻고 샌드박스에서는 꺼진다([문서](https://agent.horon.ai/ko/reference/runtime/tools#browser-browser)). |
| 디버거 | `debug`가 lldb-dap, gdb, debugpy, Delve 아래에서 프로그램을 실행하거나 붙는다. 중단점, 단계 실행, 변수를 쓰며 명령과 같은 승인과 샌드박스를 거친다([문서](https://agent.horon.ai/ko/reference/runtime/tools#debugger-debug)). |
| 편집 뒤 오류 알림 | 실행 중인 언어 서버가 모델이 바꾼 파일을 검사한다. 변경을 늦추지 않고, 새 오류는 턴이 끝나기 전에 모델에게 전달된다([문서](https://agent.horon.ai/ko/reference/runtime/edit-diagnostics)). |
| 풀 리퀘스트, 이슈, 노트북 | `read pr://<번호>`와 `issue://<번호>`는 사용자의 `gh` 로그인으로 한 페이지를 보여 준다. `.ipynb` 파일은 셀 단위로 읽고 고친다([문서](https://agent.horon.ai/ko/reference/runtime/tools#jupyter-노트북을-셀로-다루기)). |
| 샌드박스 | `[sandbox] enabled = true`면 운영체제가 모델의 명령과 파일 도구를 작업 공간 안에 가둔다. 네트워크도 끊을 수 있다. 기본은 꺼짐([문서](https://agent.horon.ai/ko/reference/safety/security#명령-샌드박스)). |
| 루프와 리뷰 | `/loop 10m <프롬프트>`는 세션에서 프롬프트를 반복하고, `/review`는 편집하지 않는 두 번째 에이전트가 작업 트리, 범위, 커밋, 풀 리퀘스트를 검토한다([문서](docs/tui.md)). |
| 기기 전체 설정 | 관리자의 `managed.toml`이 그 기기의 모든 사용자에게 설정값을 고정한다([문서](docs/configuration.md)). |
| OpenTelemetry | `[features] otel = true`면 프롬프트, 답, 도구 본문 없이 추적, 지표, 이벤트를 보낸다([문서](docs/configuration.md#opentelemetry)). |
| Vim 키 | `editor.vim = true`면 터미널 입력창에 Vim 모드가 생긴다([문서](docs/tui.md)). |
| 워크스페이스 신뢰 | 프로젝트 안의 MCP 설정은 다이제스트를 신뢰하기 전까지 건너뛰고, `--trust-workspace`가 그 결정을 기록한다([문서](https://agent.horon.ai/ko/reference/safety/security)). |
| OpenSSL 없는 TLS | 내장 webpki 루트와 OS 신뢰 저장소를 합쳐 쓰는 rustls다. Linux 바이너리는 glibc, libm, libgcc_s만 있으면 뜬다([문서](https://agent.horon.ai/ko/reference/release/install)). |

</details>

## 구조

<p align="center">
  <img src="packages/docs-site/images/reference/assets/architecture.svg" alt="구조: SDK와 ACP로 연결한 에디터는 하네스 API와 ACP 어댑터로, 터미널 클라이언트 horon-tui도 같은 경로로 에이전트 데몬에 닿고, 인자 없는 run은 에이전트를 프로세스 안에서 돌린다. 데몬은 세션을 이벤트 로그에 저장하며 프로파일의 엔드포인트를 직접 호출한다" width="860">
</p>

크레이트 경계와 플랫폼 어댑터는 [agent.horon.ai/ko/reference/architecture/crates](https://agent.horon.ai/ko/reference/architecture/crates), 데몬·세션·소켓은 [agent.horon.ai/ko/reference/architecture/server](https://agent.horon.ai/ko/reference/architecture/server)에 있다. 터미널 라이브러리가 에이전트 바이너리에 들어오지 않도록 CI에서 `scripts/ci/check_headless_graph.py`가 확인하며, `horon-agent`에서 `ratatui`, `crossterm`, `horon-tui`, `horon-agent-tui*` 크레이트 중 하나라도 닿으면 실패한다.

## 벤치마크

<!-- bench-summary:start -->

`.github/workflows/benchmark-docs.yml`이 이 요약을 그 실행의 `compare.json`에서 다시 씁니다. 버전 표기는 러너가 실제로 설치한 실행 파일에서 읽은 값이지 손으로 적은 상수가 아닙니다.

측정 커밋 `0aa3e024d60e3a7798b87cbf43fce99bc3071098`, 2026-12-31 03:02 UTC. OS마다 다른 기계이므로 같은 줄 안에서만 비교합니다.
jcode v1.12.0(릴리스 `v1.12.0`, 커밋 `770a7a7be28b89925fb87b12deb5b09919f25fba`).

| Linux (`ubuntu-24.04`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 원샷 프롬프트 시간 | 32.5 ms | 138.8 ms | 140.4 ms | 299.4 ms | 1.99 s | 300.4 ms | 1.33 s | 4.50 s |
| 스킬 호출 시간 | 29.9 ms | 43.4 ms | 125.1 ms | 354.7 ms | 2.24 s | 403.3 ms | 1.24 s | 5.03 s |
| MCP 도구 호출 시간 | 44.5 ms | 149.6 ms | 162.6 ms | 329.7 ms | 2.03 s | 432.0 ms | 2.29 s | 5.00 s |
| 원샷 프롬프트 메모리 | 42.2 MB | 56.0 MB | 149.5 MB | 218.7 MB | 603.8 MB | 125.9 MB | 329.7 MB | 485.0 MB |
| 세션 하나당 늘어나는 메모리 | 101.1 KB | 158.7 KB | 144.2 MB | 169.1 MB | 10.9 MB | 140.8 MB | 373.4 MB | 375.3 MB |
| 설치 크기 | 96.1 MB | 159.8 MB | 653.1 MB | 436.4 MB | 647.5 MB | 125.4 MB | 360.1 MB | 685.1 MB |
| 첫 모델 요청 본문 / 도구 목록 바이트 | 4,815 / 1,914 | 2,796 / 1,101 | 49,460 / 31,486 | 37,543 / 16,738 | 2,659 / 0 | 5,598 / 2,841 | 35,173 / 20,152 | 31,638 / 2,963 |

| macOS (`macos-latest`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 원샷 프롬프트 시간 | 54.4 ms | 508.7 ms | 309.6 ms | 578.2 ms | 2.88 s | 525.2 ms | 1.82 s | 8.77 s |
| 스킬 호출 시간 | 64.4 ms | 376.3 ms | 319.0 ms | 866.7 ms | 3.35 s | 838.8 ms | 1.81 s | 8.11 s |
| MCP 도구 호출 시간 | 109.3 ms | 408.1 ms | 373.5 ms | 743.2 ms | 3.12 s | 674.3 ms | 3.32 s | 8.46 s |
| 원샷 프롬프트 메모리 | 30.7 MB | 40.8 MB | 141.2 MB | 156.5 MB | 594.8 MB | 138.3 MB | 367.9 MB | 462.0 MB |
| 세션 하나당 늘어나는 메모리 | 163.0 KB | 165.1 KB | 138.8 MB | 117.1 MB | 13.5 MB | 160.6 MB | 299.7 MB | 379.7 MB |
| 설치 크기 | 81.9 MB | 170.6 MB | 679.7 MB | 388.5 MB | 364.3 MB | 125.4 MB | 334.5 MB | 667.5 MB |
| 첫 모델 요청 본문 / 도구 목록 바이트 | 4,652 / 1,914 | 2,637 / 1,101 | 50,268 / 32,276 | 37,564 / 16,738 | 2,659 / 0 | 5,609 / 2,841 | 34,150 / 20,152 | 31,688 / 2,963 |

| Windows (`windows-latest`) | horon | jcode | Claude Code | Codex CLI | OpenCode | pi | oh-my-pi (omp) | oh-my-openagent (omo) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 원샷 프롬프트 시간 | 75.3 ms | 124.0 ms | 483.7 ms | 1.56 s | 3.79 s | 461.3 ms | 1.68 s | 12.35 s |
| 스킬 호출 시간 | 79.1 ms | 152.1 ms | 369.3 ms | 1.68 s | 3.60 s | 475.7 ms | 2.47 s | 11.31 s |
| MCP 도구 호출 시간 | 97.9 ms | 261.6 ms | 411.6 ms | 596.3 ms | 2.76 s | 510.4 ms | 3.67 s | 11.55 s |
| 원샷 프롬프트 메모리 | 34.8 MB | 36.8 MB | 198.4 MB | 267.1 MB | 782.0 MB | 134.9 MB | 326.7 MB | 569.3 MB |
| 세션 하나당 늘어나는 메모리 | 75.8 KB | 90.6 KB | 128.6 MB | 122.8 MB | 5.2 MB | 105.7 MB | 359.4 MB | 488.6 MB |
| 설치 크기 | 106.5 MB | 169.5 MB | 657.3 MB | 515.1 MB | 639.1 MB | 125.4 MB | 365.5 MB | 626.7 MB |
| 첫 모델 요청 본문 / 도구 목록 바이트 | 4,731 / 1,914 | 2,727 / 1,104 | 54,365 / 36,246 | 39,233 / 17,903 | 2,659 / 0 | 5,618 / 2,841 | 34,175 / 20,141 | 31,847 / 2,963 |

[실행](https://github.com/horon-ai/agent/actions/runs/52887218068)

<!-- bench-summary:end -->

이 값은 한 커밋에서 CI로 얻은 표본이며 보장이 아니다. 도구 여덟 개의 전체 표, TUI 측정, 측정 방법, 수치가 말해 주지 않는 것은 [agent.horon.ai/ko/reference/performance/results](https://agent.horon.ai/ko/reference/performance/results)와 [agent.horon.ai/ko/reference/performance/benchmark](https://agent.horon.ai/ko/reference/performance/benchmark)에 있다.

## 설정 기본값

<details>
<summary>기본값 전체</summary>

| 설정 | 기본값 | 다른 값 |
| --- | --- | --- |
| 도구 프로필(`--tool-profile`, `[tools] profile`) | `core` | `full`, `acp`, `minimal`, `none` |
| `[acp] profile` | `standard` | `extended`, `full` |
| `[tools] ask_policy` | `recommended` | `error` |
| `[tools] bash_pty` | `auto` | `off`, `always` |
| `[tools] edit_diagnostics` | `running` | `start`, `off` |
| `[sandbox] enabled` | `false` | `true`는 명령과 파일 도구가 작업 폴더만 바꾸게 한다([자세히](https://agent.horon.ai/ko/reference/safety/security#명령-샌드박스)) |
| `[tools] bash_direnv` | `false` | `true`는 신뢰한 작업 폴더에서 승인된 direnv 파일의 새 변수를 가져온다 |
| `[tools] output_column_cap` | `0`(꺼짐) | 텍스트 미리보기 한 줄에 표시할 유니코드 문자 수(양의 정수) |
| `[features] turn_recovery` | `conservative` | `aggressive`, `off` |
| `[agents] swarm_child_runtime_secs`, `swarm_child_request_limit` | `0`(꺼짐) | 자식별 실행 시간(초) 또는 모델 요청 횟수를 양의 정수로 지정한다 |
| `[agents] swarm_child_request_notice`, `swarm_max_spawn_effort` | `true`, 미설정 | 마지막 요청 알림을 끄거나 자식 생성 시 추론 강도 상한을 지정한다 |
| `[storage] sync` | `full`(정전에도 기록이 남는다) | `fast` |
| `[server] idle_hibernation_secs` | `1800` | `0`이면 끈다 |
| `[persona] active` | 미설정(내장 `horon`) | `~/.horon/personas/`의 전역 페르소나 id |
| `serve`의 업데이트 확인 | 실행하지 않음 | `--no-update`가 어디서든 건너뛴다 |

</details>

계약에 속하는 기본값 전체는 [`AGENTS.ko.md`](AGENTS.ko.md)에 있다.

## 문서

문서는 두 벌이다. 개발자 레퍼런스는 [agent.horon.ai](https://agent.horon.ai)의 Reference 탭이며 [packages/docs-site](packages/docs-site)에 영어와 한국어로 쓰고, 안내 페이지는 영어로 쓴다. 에이전트용 문서는 영어로 쓴 [docs/](docs/README.md) 폴더이고 바이너리에 들어가 `horon` 도구가 검색하며 `read horon://<페이지>`로 읽는다(`horon://tools.md`).

| 주제 | 문서 |
| --- | --- |
| 문서 사이트(`agent.horon.ai`) | [https://agent.horon.ai](https://agent.horon.ai) |
| 문서 사이트 원본 | [packages/docs-site](packages/docs-site) |
| 색인과 고정 요구사항 | [agent.horon.ai/ko/reference](https://agent.horon.ai/ko/reference) |
| 설계 원칙 | [PHILOSOPHY.ko.md](PHILOSOPHY.ko.md) |
| 터미널 클라이언트와 사용자 파일 | [agent.horon.ai/ko/reference/runtime/tui](https://agent.horon.ai/ko/reference/runtime/tui) |
| 모델 엔드포인트와 API 키 | [agent.horon.ai/ko/reference/provider/model](https://agent.horon.ai/ko/reference/provider/model) |
| 에디터와 ACP | [agent.horon.ai/ko/reference/protocol/acp](https://agent.horon.ai/ko/reference/protocol/acp) |
| 표준 입출력 RPC 호스트 프로그램 | [agent.horon.ai/ko/reference/protocol/rpc](https://agent.horon.ai/ko/reference/protocol/rpc) |
| SDK용 하네스 API | [agent.horon.ai/ko/reference/protocol/harness-api](https://agent.horon.ai/ko/reference/protocol/harness-api) |
| 도구, 승인, 편집 안전 장치 | [agent.horon.ai/ko/reference/runtime/tools](https://agent.horon.ai/ko/reference/runtime/tools) |
| 턴, 복구, `--resume` | [agent.horon.ai/ko/reference/runtime/turns](https://agent.horon.ai/ko/reference/runtime/turns) |
| 릴리스 설치와 Linux 서버 | [agent.horon.ai/ko/reference/release/install](https://agent.horon.ai/ko/reference/release/install) |
| 성능 측정 방법과 결과 | [agent.horon.ai/ko/reference/performance/benchmark](https://agent.horon.ai/ko/reference/performance/benchmark) |

## 기여

먼저 [`AGENTS.ko.md`](AGENTS.ko.md)를 읽는다. 이 문서가 최상위 계약이다. 모든 변경은 세 가지를 지킨다. 에이전트 바이너리 `horon-agent`에 터미널 UI 없음(TUI 모드는 TUI 바이너리 `horon-tui`에 있다), ACP v1·v2 모두 지원, 기록된 기준선 대비 측정된 성능 회귀 없음.

- `dev`에서 브랜치를 만들고 `dev`로 풀 리퀘스트를 연다. `main`은 릴리스 풀 리퀘스트로 바뀐다. 모든 풀 리퀘스트는 이 저장소의 실제 이슈를 연결해야 한다(`Closes #123`). `Require Linked Issue` 검사가 이를 확인한다.
- 전체 워크스페이스 검증은 GitHub Actions가 맡으며, 모든 풀 리퀘스트는 경고 0건(`python3 scripts/ci/run_warnings.py <run-id>`)으로 끝나야 한다. `AGENTS.ko.md`의 CI 우선 원칙에 따라 에이전트 세션은 로컬에서 단일 크레이트 검사(`cargo check --locked -p <크레이트>`)나 문서 게이트만 돌린다.

  ```sh
  python3 scripts/ci/check_docs_links.py
  python3 scripts/ci/check_docs_pairs.py
  python3 scripts/ci/sync_docs_site.py --check
  ```

- 전용 빌드 머신에서 수동 CI 검증을 끝까지 돌릴 때는 `scripts/ci/check_all.sh`가 Format·Quality Guardrails와 함께 `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`를 실행한다.
- 성능 주장은 개발자 기계가 아니라 GitHub Actions의 벤치마크 워크플로에서 낸다.

## 라이선스

[MIT](LICENSE). 저작권 2025 Jeremy Huang, 2026 horon-ai.
