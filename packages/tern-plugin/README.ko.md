# Tern용 Horon

먼저 [Horon을 설치](../../README.ko.md#설치)하고 모델 제공자를 설정합니다. Tern 기본 구조화 채팅은 **이 플러그인을 설치하지 않아도, Python 없이도** 바로 동작합니다. `horon install-release`와 `horon update`가 `HORON_NO_TERN`, `HORON_NO_SETUP`, `CI`가 설정되지 않은 한 Tern의 `settings.json`(`agents.custom`)에 `horon`(`args: ["acp"]`)을 자동으로 등록하거나 복구하며, Tern 안에서 인자 없는 `horon`이나 대화형 `horon-tui`를 실행하면 기존 셸에서도 곧바로 `tern acp horon`으로 네이티브 채팅을 엽니다.

이 선택 플러그인은 추가 Tern UI와 단축 기능이 필요할 때만 설치합니다. Tern에서 `horon --version`이 동작하면 이 저장소에서 다음 명령을 실행합니다.

```sh
tern plugin install ./packages/tern-plugin
```

선택 플러그인이 기본 네이티브 Tern 채팅에 덧붙이는 기능은 다음과 같습니다.

- **시각 스타일과 아이콘**: [Horon](https://horon.ai) 워드마크와 도트 여명 배경(`wordmark.css`, `sky.css`, 첫 메시지를 보내면 사라짐), Horon 탭·패널 목록·보관 카드의 horon.ai 부엉이 눈 아이콘(`icon.css`, `window.luau`), 슬래시 메뉴 아이콘(`commands.css`).
- **Tern 명령 팔레트 단축 명령**: `Horon: New chat`, `Horon: Ask in a new chat`, `Horon: Browse sessions`, `Horon: Continue last session`, `Horon: Open terminal`.
- **Magpie 구독 한도 위젯**: Tern 사용량 위젯용 `quota/status`(`HORON_TERN_QUOTA_PROVIDER`)를 제공합니다(Python 3.11 이상 필요).
- **구버전 Horon 호환**: 예전 Horon 바이너리를 위한 Python 표시 브리지와 셸 래퍼(및 `launch.sh`의 `--effort` 전달).

설치 직후 또는 다음 실행 때 Tern이 플러그인을 불러옵니다. 기존 기본 에이전트는 그대로 유지되며, 새 에이전트 블록에서도 Horon을 기본으로 쓰려면 설정 → 에이전트 → 사용자 지정 에이전트에서 **Horon**을 선택합니다. 설정 → 에이전트 → 채팅에서 작업 접기와 변경 내역 표시 방식을 조정합니다. 모든 네이티브 채팅 화면에는 Tern 1.0.3 이상을 권장하며, Python 3.11 이상은 선택 Magpie 한도 위젯이나 구버전 Horon 바이너리에서만 필요합니다.

| Tern 명령 팔레트 (플러그인 사용 시) | 셸 명령 (플러그인 없이 동작) | 동작 |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` 또는 `tern acp horon` | 현재 폴더에서 Tern 채팅을 엽니다. |
| Horon: Ask in a new chat | `tern acp horon --prompt '프로젝트를 설명해 줘'` | 새 채팅에 첫 질문을 보냅니다. |
| Horon: Browse sessions | `horon --resume` | 저장한 대화를 고릅니다. |
| Horon: Continue last session | `horon --continue` | 현재 폴더의 최근 대화를 엽니다. |
| Horon: Open terminal | `HORON_NO_TERN=1 horon`, `tern plain horon` 또는 `TERN_TSP=0 horon` | Horon의 터미널 화면과 단축키를 사용합니다. |
| 셸 명령 | `horon run '저장소를 요약해 줘'` | 한 번 실행하고 종료 코드를 반환합니다. |

기존 셸을 포함한 모든 Tern 통합 셸에서 `horon --resume ID`, `horon --model MODEL`, `horon --add-dir PATH`를 쓸 수 있습니다(플러그인 셸 래퍼는 새 셸에서 `--effort`도 전달합니다). 모드까지 지정하려면 `tern acp horon --mode ask-commands --model MODEL`을 실행합니다. Tern이 채팅 화면과 파일 첨부, 승인 요청, 중단, 저장한 세션 복원을 담당합니다. Horon은 [ACP 연결 프로그램](../docs-site/ko/reference/protocol/acp.mdx)으로 표준 입출력을 주고받습니다. `/`를 입력하면 [명령](#명령) 목록이 나옵니다. Horon에 설정한 제공자와 `[acp]` 도구 목록(기본값 `acp` 그대로면 `[tools] profile`을 물려받음), `[tools] approval_mode`가 적용됩니다. 명령 실행과 파일 쓰기 전에 묻도록 하려면 `[tools]` 아래에 `approval_mode = "write"`를 지정합니다. 어댑터와 플러그인 모두 도구 호출을 자동으로 승인하지 않습니다. 실행 중인 응답은 Esc로 중단합니다. 닫은 채팅은 세션 목록에서 다시 엽니다.

## 명령

`/`를 입력하면 `horon acp`가 공용 슬래시 명령 카탈로그를 네이티브로 제공하며, 플러그인의 `commands.css`가 로드되어 있으면 각 명령의 아이콘이 Tern 아이콘 칸에 표시됩니다. 이름 일부를 입력해 목록을 좁히거나 `/commands`를 보내 전체 목록에서 고릅니다.

- `/switch`, `/effort`처럼 값이 정해진 명령은 이름 아래에 모든 값이 나옵니다. 줄을 고른 뒤 Enter를 한 번 더 누르면 실행합니다.
- 이름만 보내면 선택 창에서 값을 고릅니다.
- 두 번째 값도 이름 아래에 나옵니다. `/irc`에는 `irc policy ask`가, `/persona`에는 페르소나마다 `persona use`가 보입니다. Tern은 띄어쓰기를 입력하면 목록을 닫으므로 그 전에 줄을 고릅니다. `/irc policy`나 `/subagents set`까지만 보내면 빠진 값을 선택 창이 차례로 묻습니다.
- `/skill:`을 입력하면 스킬 목록이 나옵니다. Tern은 한 번에 50줄까지 보여 주므로 이름 일부를 입력하거나 `/skills`를 보내 전체에서 고릅니다. `/skill:review 마지막 커밋`처럼 이름 뒤에 맡길 일을 씁니다. 같은 이름의 명령이 없으면 `/review-notes`처럼 이름만 써도 됩니다.
- 명령 파일과 설치한 패키지의 명령도 함께 나옵니다.
- `/settings`, `/keys`, `/voice`처럼 터미널 화면이 필요한 명령은 이 세션을 터미널에서 여는 명령줄을 알려 줍니다.
- `/agent_models`는 Horon의 `/agents`입니다. Tern이 `/agents`를 실행 중인 하위 에이전트 목록에 씁니다.

`/model`, `/new` 같은 Tern 자체 명령은 전체 목록에서 아이콘이 나오고, 목록을 좁히면 Tern의 기본 빗금으로 보입니다.

## 화면에 표시되는 항목

Tern이 연결되면(`clientInfo.name == "tern"`), `horon acp`가 Rust에서 Tern 표시 변환을 모두 네이티브로 처리합니다. Tern으로 보내는 표시용 사본만 바꾸며 도구 실행, 모델 입력, 저장된 대화는 원래 데이터를 유지합니다. 선택 플러그인의 `acp.py` 래퍼가 함께 설치되어 있으면 `nativePresentation: true`를 협상해 최신 Horon 프레임을 그대로 통과시키며, 선택 Magpie `quota/status` 위젯만 처리합니다(구버전 Horon 바이너리에 대해서만 Python 측 표시 변환으로 대체합니다).

| 항목 | Tern에서 보이는 내용 |
|---|---|
| 대화, 추론, 파일 첨부, 승인 | Tern의 마크다운, 코드, 접힌 추론, 첨부와 승인 화면을 사용합니다. |
| 명령 실행 | 실행 목적, 명령어, 출력과 완료 상태를 구분합니다. 실패 결과에 종료 코드가 있으면 함께 표시합니다. |
| 파일과 폴더 | Horon이 줄 범위와 줄 번호, 들여쓰기, 하위 경로를 표시하고 편집용 표식을 코드에서 분리합니다. |
| 검색 | 일치 줄과 주변 줄을 파일별로 묶고 파일 검색은 경로만 나열합니다. 위치 검색은 일치한 파일과 행으로 연결합니다. |
| 쓰기와 수정 | Horon이 보낸 변경 전후 내용으로 Tern이 차이와 증감 줄 수를 표시합니다. 저장한 대화에 원본이 없으면 현재 파일로 추정하지 않습니다. |
| 할 일, 질문, 하위 작업 | 계획과 체크리스트, 사용자가 고른 답, 판정 결과, 위임한 작업의 설명과 결과를 표시합니다. 자동 선택은 원문으로 구분합니다. |
| 웹 검색, 외부 도구와 묶음 실행 | 검색 요약과 출처를 표시합니다. MCP 호출은 서버와 도구 이름을 사용합니다. 묶음 결과와 전용 카드가 없는 도구는 일반 카드에 담습니다. |
| 사용량 | 응답별 토큰 수, 문맥 사용량과 집계 가능한 USD 비용을 표시합니다. |
| 이미지 | Horon이 전송된 이미지와 `generate_image`가 Horon의 `generated-images` 폴더에 저장한 8 MiB 이하의 PNG, JPEG, WebP를 미리 봅니다. 파일을 읽을 수 없으면 원래 경로를 유지합니다. |

## 진행 상황과 사용량

- 입력창 위의 하위 작업을 클릭하거나 `/agents`에서 선택하면 지시 내용과 도구 호출, 그 결과, 답변을 읽을 수 있습니다. 카드에는 지금 실행하는 명령이나 파일이 나옵니다. Esc를 누르면 부모 대화로 돌아갑니다. swarm 워커와 그 워커가 띄운 워커도 같은 방식으로 표시됩니다.
- 백그라운드 하위 작업이 끝나거나 실패하거나 중단되면 대화에 한 줄이 남고, 그 결과를 받은 Horon의 답변이 이어집니다.
- 하위 작업의 도구 입력과 결과, 답변은 민감한 값을 가리고 길이를 줄여 Tern에 보냅니다. 구버전 데몬은 도구 이름과 최종 답변만 보낼 수 있습니다.
- `horon acp`는 `[acp] tool_profile`이 기본값 `acp` 그대로일 때 Tern에 대해 지연된 `[tools] profile` 상속을 네이티브로 적용해 Python 없이도 `task`를 쓸 수 있게 하며, 데몬이 막 시작된 경우 모델 카탈로그를 미리 준비하고 하위 작업·swarm 진행 상황을 실시간으로 보냅니다. 명시한 `[acp] profile`, `[acp] tool_profile`(`minimal` 등)이나 환경 변수 설정이 우선하며, 이미 실행 중인 데몬의 도구 목록은 그대로 유지합니다.
- Python 3.11 이상과 선택 플러그인이 설치된 Magpie 프로필에서는 `acp.py`가 같은 세션의 오늘 사용 기록과 제공자별 구독 한도(`quota/status`)를 조회합니다. 명령 팔레트의 **위젯 편집**에서 Horon 사용량을 추가합니다. 여러 계정의 잔량은 합치지 않습니다. 다른 프로필에서 같은 제공자의 Magpie 한도를 보려면 `HORON_TERN_QUOTA_PROVIDER`에 제공자 ID를 지정합니다.
- 다른 모델은 `horon acp`가 Horon의 로컬 가격표에 일치하는 단가로 이번 연결의 예상 USD 비용을 계산해 표시합니다. 금액은 실제 청구서와 다를 수 있으며, 기록이나 단가가 없으면 금액을 표시하지 않습니다.

## 문제 해결과 제거

- `horon install-release`와 `horon update`는 `HORON_NO_TERN`, `HORON_NO_SETUP`, `CI`가 설정되지 않은 한 Tern의 `settings.json`(`agents.custom`)에 `horon`을 자동으로 등록합니다. 선택 플러그인을 쓰는 경우 `tern plugin list`와 Tern의 플러그인 설정도 함께 확인합니다. 모델이 없으면 Horon에서 제공자를 설정합니다. 다른 명령이 이미 `horon`이라는 이름을 쓰면 사용자 지정 에이전트에서 이름을 바꿉니다. 기존에 직접 등록한 호환 항목의 인수와 환경은 유지합니다.
- Horon(그리고 선택 플러그인을 쓴다면 플러그인)을 Horon이 실행되는 기기에 설치합니다. Tern 안(`TERM_PROGRAM=tern`, `TERN_PANE`, `TERN_WINDOW_PANE`, 또는 `@tern-tsp`가 있는 `TMUX`)에서는 기존 셸에서도 인자 없는 `horon`과 대화형 `horon-tui`(절대 경로 및 `--cwd`, `--session ID`, `--resume`, `--continue`, `--model`, `--add-dir` 포함)가 곧바로 `tern acp horon`으로 넘어갑니다. 구버전 Horon 바이너리는 플러그인 셸 래퍼나 `tern acp horon`이 필요합니다.
- 다음 옵트아웃은 자동으로 인식해 터미널 UI나 헤드리스 모드로 내려갑니다: `HORON_NO_TERN=1`, `HORON_NO_TUI=1`, `TERN_TSP=0`, `tern plain horon`, 파이프 입력, TUI 전용 옵션, `STY`(screen), `ZELLIJ`, `@tern-tsp`가 없는 `TMUX`, 그리고 Tern `settings.json`(`native_surfaces: false`, `agents.auto_acp: false`, 또는 `agents.keep_tui`의 `"horon"`). 실패한 질문은 자동으로 다시 보내지 않습니다.
- omp 전용 링크와 자동 설치, Carly의 내부 모델, omp 전용 대화 내역 기능은 바뀌지 않습니다. Horon은 ACP에서 세션 분기를 제공하지 않습니다. Horon 전용 대화형 명령은 터미널 모드로 사용합니다.
- `tern plugin remove horon` 뒤에 `horon`, `horon-tui`, `horon install-release`, `horon update`를 실행하면 사라진 플러그인 런처를 가리키는 Tern `settings.json` 항목을 자동으로 감지해 `horon`(`args: ["acp"]`)으로 복구하므로 플러그인 없는 네이티브 채팅이 계속 동작합니다. 플러그인의 PATH 래퍼를 비우려면 새 셸을 엽니다. Tern에서 Horon을 더 이상 쓰지 않을 때만 사용자 지정 에이전트에서 `horon` 항목을 지웁니다. 저장한 대화와 제공자 설정은 유지됩니다.

## 개발

`icon.css`에는 `icons/tile.svg`와 `icons/horon.svg`가 들어 있습니다. 둘 중 하나를 바꾸면 다시 인코딩해 넣고 `make test`로 일치하는지 확인합니다. Rust로 작성한 하늘 생성기를 바꾼 뒤 `make sky`로 `sky-dots.css`를 다시 만듭니다. Tern이 각 창 크기에 맞춰 도트와 별, 수평선을 그립니다. `wordmark.css`는 공식 사이트 첫 화면에 있는 벡터 경로 6개를 담고 있으며 테마에 맞춰 글자색이 바뀝니다.

개발할 때 `tern plugin link ./packages/tern-plugin`으로 폴더를 연결하고 `tern plugin unlink horon`으로 해제합니다. Tern은 폴더를 그대로 설치합니다. 별도 빌드나 서비스가 필요 없습니다. 이 폴더에서 `make check`로 Luau 컴파일, `tern plugin types` 기준 타입 검사, ShellCheck, 임시 설치와 가상 터미널 검사를 실행합니다. Unix 환경에 Tern, Luau, luau-lsp, ShellCheck, make, Python 3.10 이상이 필요합니다. `make smoke`에는 Horon과 데스크톱 세션도 필요합니다. 독립된 Tern 창에서 로컬 시험 서버와 통신합니다.
