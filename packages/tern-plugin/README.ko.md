# Tern용 Horon

터미널 클라이언트를 포함해 [Horon을 설치](../../README.ko.md#설치)하고 모델 제공자를 설정합니다. Tern에서 `horon --version`이 동작하면 이 저장소에서 다음 명령을 실행합니다.

```sh
tern plugin install ./packages/tern-plugin
```

설치 직후 또는 다음 실행 때 Tern이 플러그인을 불러옵니다. 설정 → 에이전트 → 사용자 지정 에이전트에 **Horon**이 추가됩니다. 기존 기본값은 유지합니다. 새 에이전트 블록에서도 Horon을 쓰려면 기본 에이전트로 선택합니다. 명령 자동 연결은 **새 셸**부터 적용됩니다.

새 대화에는 [Horon](https://horon.ai)의 워드마크와 실행 중인 버전이 나타납니다. 첫 메시지를 보내면 도트로 그린 하늘이 사라지고 대화가 시작됩니다. Horon이 실행 중인 탭과 패널 목록, 보관한 카드에는 모든 에이전트가 함께 쓰는 Tern 기본 아이콘 대신 horon.ai의 부엉이 눈 아이콘이 나옵니다. 설정 → 에이전트 → 채팅에서 작업 접기와 변경 내역 표시 방식을 조정합니다. 전체 기능에는 Tern 1.0.3 이상과 Python 3.11 이상을 권장합니다. Python이 없으면 `horon acp`를 직접 실행하므로 플러그인의 추가 변환은 적용되지 않습니다.

| Tern 명령 팔레트 | 셸 명령 | 동작 |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` 또는 `tern acp horon` | 현재 폴더에서 Tern 채팅을 엽니다. |
| Horon: Ask in a new chat | `tern acp horon --prompt '프로젝트를 설명해 줘'` | 새 채팅에 첫 질문을 보냅니다. |
| Horon: Browse sessions | `horon --resume` | 저장한 대화를 고릅니다. |
| Horon: Continue last session | `horon --continue` | 현재 폴더의 최근 대화를 엽니다. |
| Horon: Open terminal | `tern plain horon` 또는 `TERN_TSP=0 horon` | Horon의 터미널 화면과 단축키를 사용합니다. |
| 셸 명령 | `horon run '저장소를 요약해 줘'` | 한 번 실행하고 종료 코드를 반환합니다. |

새 셸에서는 `horon --resume ID`, `horon --model MODEL`, `horon --add-dir PATH`를 사용할 수 있습니다. 모드까지 지정하려면 `tern acp horon --mode ask-commands --model MODEL`을 실행합니다. Tern이 채팅 화면과 파일 첨부, 승인 요청, 중단, 저장한 세션 복원을 담당합니다. Horon은 [ACP 연결 프로그램](../docs-site/ko/reference/protocol/acp.mdx)으로 표준 입출력을 주고받습니다. 채팅에서 `/model`, `/models`, `/effort`로 모델과 추론 수준을 조정합니다. Horon에 설정한 제공자와 `[acp]` 도구 목록, `[tools] approval_mode`가 적용됩니다. 명령 실행과 파일 쓰기 전에 묻도록 하려면 `[tools]` 아래에 `approval_mode = "write"`를 지정합니다. 플러그인은 자동으로 승인하지 않습니다. 실행 중인 응답은 Esc로 중단합니다. 닫은 채팅은 세션 목록에서 다시 엽니다.

## 화면에 표시되는 항목

플러그인은 화면의 문자를 다시 읽지 않고 Horon이 보내는 ACP 대화 이벤트를 해석합니다. 아래 변환은 Python 연결 프로그램이 표시용 사본에만 적용합니다. 모델에 전달하는 도구 결과와 저장된 대화는 그대로 유지합니다.

| 항목 | Tern에서 보이는 내용 |
|---|---|
| 대화, 추론, 파일 첨부, 승인 | Tern의 마크다운, 코드, 접힌 추론, 첨부와 승인 화면을 사용합니다. |
| 명령 실행 | 실행 목적, 명령어, 출력과 완료 상태를 구분합니다. 실패 결과에 종료 코드가 있으면 함께 표시합니다. |
| 파일과 폴더 | 줄 범위와 줄 번호, 들여쓰기, 하위 경로를 표시합니다. 편집용 표식은 코드에서 분리합니다. |
| 검색 | 일치 줄과 주변 줄을 파일별로 묶고 파일 검색은 경로만 나열합니다. 위치 검색은 일치한 파일과 행으로 연결합니다. |
| 쓰기와 수정 | Horon이 보낸 변경 전후 내용으로 Tern이 차이와 증감 줄 수를 표시합니다. 저장한 대화에 원본이 없으면 현재 파일로 추정하지 않습니다. |
| 할 일, 질문, 하위 작업 | 계획과 체크리스트, 사용자가 고른 답, 위임한 작업의 설명과 결과를 표시합니다. 자동 선택은 원문으로 구분합니다. |
| 웹 검색, 외부 도구와 묶음 실행 | 검색 요약과 출처를 표시합니다. MCP 호출은 서버와 도구 이름을 사용합니다. 묶음 결과와 전용 카드가 없는 도구는 일반 카드에 담습니다. |
| 사용량 | 응답별 토큰 수, 문맥 사용량과 확인 가능한 요금을 표시합니다. |
| 이미지 | 전송된 이미지와 `generate_image`가 Horon의 `generated-images` 폴더에 저장한 8 MiB 이하의 PNG, JPEG, WebP를 미리 봅니다. 파일을 읽을 수 없으면 원래 경로를 유지합니다. |

## 진행 상황과 사용량

- 입력창 위의 하위 작업을 클릭하거나 `/agents`에서 선택하면 지시 내용과 도구 진행, 답변을 읽을 수 있습니다. Esc를 누르면 부모 대화로 돌아갑니다. 새 데몬은 완성된 줄을 민감한 값이 가려진 상태로 보냅니다. 이전 데몬은 작업 진행과 최종 답변만 보낼 수 있습니다. 백그라운드 작업은 데몬이 보낸 미리보기까지 표시합니다.
- 플러그인은 `extended` 연결로 작업 업데이트를 받고 명시한 `[acp] profile`과 환경 변수 설정을 우선합니다. Python 3.11 이상에서 별도로 `[acp] tool_profile`을 지정하지 않았다면 새 데몬을 시작할 때 터미널의 도구 프로필을 요청합니다. 이미 실행 중인 데몬이나 `minimal` 같은 제한은 그대로 유지합니다.
- Magpie 프로필에서는 같은 세션의 오늘 사용 기록과 제공자별 구독 한도를 조회합니다. 명령 팔레트의 **위젯 편집**에서 Horon 사용량을 추가합니다. 여러 계정의 잔량은 합치지 않습니다. 다른 프로필에서 같은 제공자의 Magpie 한도를 보려면 `HORON_TERN_QUOTA_PROVIDER`에 제공자 ID를 지정합니다.
- 다른 모델은 Horon의 로컬 가격표에 일치하는 단가가 있으면 이번 연결의 예상 비용을 달러로 표시합니다. 금액은 실제 청구서와 다를 수 있습니다. 기록이나 단가가 없으면 금액을 표시하지 않습니다.

## 문제 해결과 제거

- `tern plugin list`와 Tern의 플러그인 설정을 확인합니다. 모델이 없으면 Horon에서 제공자를 설정합니다. 다른 명령이 이미 `horon`이라는 이름을 쓰면 사용자 지정 에이전트에서 이름을 바꿉니다. 기존에 직접 등록한 `horon acp`의 인수와 환경은 유지합니다.
- Horon을 실행할 기기에 플러그인을 설치합니다. 새 Tern 창이나 탭에서는 플러그인이 `HORON_TERN_CHAT=1`을 설정하므로 이를 지원하는 `horon-tui`를 절대 경로로 실행해도 채팅을 엽니다. `--cwd`, `--session ID`, `--resume`, `--add-dir`도 지원합니다. 이전 버전은 셸 명령으로 실행합니다. 기존 셸에서는 `tern acp horon`을 사용합니다. 파이프 입력과 TUI 전용 옵션, screen, Zellij, `@tern-tsp`가 없는 tmux에서는 원래 명령을 실행합니다. Tern의 기본 화면 표시 기능을 껐다면 `tern plain horon`을 사용합니다. 실패한 질문은 자동으로 다시 보내지 않습니다.
- omp 전용 링크와 자동 설치, Carly의 내부 모델, omp 전용 대화 내역 기능은 바뀌지 않습니다. Horon은 ACP에서 세션 분기를 제공하지 않습니다. Horon 전용 대화형 명령은 터미널 모드로 사용합니다.
- `tern plugin remove horon` 실행 후 사용자 지정 에이전트에서 플러그인이 등록한 Horon을 지우고 새 셸을 엽니다. 저장한 대화와 제공자 설정은 유지됩니다.

## 개발

`icon.css`에는 `icons/tile.svg`와 `icons/horon.svg`가 들어 있습니다. 둘 중 하나를 바꾸면 다시 인코딩해 넣고 `make test`로 일치하는지 확인합니다. Rust로 작성한 하늘 생성기를 바꾼 뒤 `make sky`로 `sky-dots.css`를 다시 만듭니다. Tern이 각 창 크기에 맞춰 도트와 별, 수평선을 그립니다. `wordmark.css`는 공식 사이트 첫 화면에 있는 벡터 경로 6개를 담고 있으며 테마에 맞춰 글자색이 바뀝니다.

개발할 때 `tern plugin link ./packages/tern-plugin`으로 폴더를 연결하고 `tern plugin unlink horon`으로 해제합니다. Tern은 폴더를 그대로 설치합니다. 별도 빌드나 서비스가 필요 없습니다. 이 폴더에서 `make check`로 Luau 컴파일과 타입 검사, ShellCheck, 임시 설치와 가상 터미널 검사를 실행합니다. Unix 환경에 Tern, Luau, luau-lsp, ShellCheck, make, Python 3.10 이상이 필요합니다. `make smoke`에는 Horon과 데스크톱 세션도 필요합니다. 독립된 Tern 창에서 로컬 시험 서버와 통신합니다.
