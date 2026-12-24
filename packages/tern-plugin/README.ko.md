# Tern용 Horon Agent

터미널 클라이언트를 포함해 [Horon을 설치](../../README.ko.md#설치)하고 모델 제공자를 설정합니다. Tern에서 `horon --version`이 동작하면 이 저장소에서 다음 명령을 실행합니다.

```sh
tern plugin install ./packages/tern-plugin
```

설치 직후 또는 다음 실행 때 Tern이 플러그인을 불러옵니다. 설정에서 에이전트의 사용자 지정 목록에 **Horon Agent**가 추가됩니다. 기존 기본값은 유지됩니다. 새 에이전트 블록에서도 Horon을 쓰려면 기본 에이전트로 선택합니다. 명령 자동 연결은 **새 셸**부터 적용됩니다.

첫 화면에는 Horon Agent와 Tern 입력창이 보입니다. 첫 메시지를 보내면 마크다운, 코드, 도구 실행 카드와 파일 변경 내역이 표시됩니다. 설정 → 에이전트 → 채팅에서 작업 접기와 변경 내역 표시 방식을 조정합니다. Python 3.8 이상이 있으면 플러그인이 실시간 대화와 저장된 대화에서 Horon의 ACP 이벤트를 읽어 명령 설명과 종료 코드, 검색, 위임한 작업을 카드에 표시합니다. Python이 없으면 `horon acp`를 바로 실행하므로 첫 모델 목록과 일부 카드에서 세부 정보가 빠질 수 있습니다.

| Tern 명령 팔레트 | 셸 명령 | 동작 |
|---|---|---|
| Horon: New chat | `horon`, `horon-tui`, `horon-agent`, `hrn` 또는 `tern acp horon` | 현재 폴더에서 Tern 채팅을 엽니다. |
| Horon: Ask in a new chat | `tern acp horon --prompt '프로젝트를 설명해 줘'` | 새 채팅에 첫 질문을 보냅니다. |
| Horon: Browse sessions | `horon --resume` | 저장한 대화를 고릅니다. |
| Horon: Continue last session | `horon --continue` | 현재 폴더의 최근 대화를 엽니다. |
| Horon: Open terminal | `tern plain horon` 또는 `TERN_TSP=0 horon` | Horon의 터미널 화면과 단축키를 사용합니다. |
| 셸 명령 | `horon run '저장소를 요약해 줘'` | 한 번 실행하고 종료 코드를 반환합니다. |

새 셸에서는 `horon --resume ID`, `horon --model MODEL`, `horon --add-dir PATH`를 사용할 수 있습니다. 모드까지 지정하려면 `tern acp horon --mode ask-commands --model MODEL`을 실행합니다. Tern이 채팅 화면과 파일 첨부, 승인 요청, 중단, 저장한 세션 복원을 담당합니다. Horon은 [ACP 연결 프로그램](../docs-site/ko/reference/protocol/acp.mdx)으로 표준 입출력을 주고받습니다. 채팅에서 `/model`, `/models`, `/effort`로 모델과 추론 수준을 조정합니다. Horon에 설정한 제공자와 `[acp]` 도구 목록, `[tools] approval_mode`가 적용됩니다. 명령 실행과 파일 쓰기 전에 묻도록 하려면 `[tools]` 아래에 `approval_mode = "write"`를 지정합니다. 플러그인은 자동으로 승인하지 않습니다. 실행 중인 응답은 Esc로 중단합니다. 닫은 채팅은 세션 목록에서 다시 엽니다.

## 문제 해결과 제거

- `tern plugin list`와 Tern의 플러그인 설정을 확인합니다. 모델이 없으면 Horon에서 제공자를 설정합니다. 다른 명령이 이미 `horon`이라는 이름을 쓰면 사용자 지정 에이전트에서 이름을 바꿉니다. 기존에 직접 등록한 `horon acp`의 인수와 환경은 유지합니다.
- Horon을 실행할 기기에 플러그인을 설치합니다. 새 Tern 창이나 탭에서는 플러그인이 `HORON_TERN_CHAT=1`을 설정하므로 이를 지원하는 `horon-tui`를 절대 경로로 실행해도 채팅을 엽니다. `--cwd`, `--session ID`, `--resume`, `--add-dir`도 지원합니다. 이전 버전은 셸 명령으로 실행합니다. 기존 셸에서는 `tern acp horon`을 사용합니다. 파이프 입력과 TUI 전용 옵션, screen, Zellij, `@tern-tsp`가 없는 tmux에서는 원래 명령을 실행합니다. Tern의 기본 화면 표시 기능을 껐다면 `tern plain horon`을 사용합니다. 실패한 질문은 자동으로 다시 보내지 않습니다.
- omp 전용 링크와 자동 설치, Carly의 내부 모델, omp 전용 대화 내역 기능은 바뀌지 않습니다. Horon은 ACP에서 세션 분기를 제공하지 않습니다. Horon 전용 대화형 명령은 터미널 모드로 사용합니다.
- `tern plugin remove horon` 실행 후 사용자 지정 에이전트에서 플러그인이 등록한 Horon Agent를 지우고 새 셸을 엽니다. 저장한 대화와 제공자 설정은 유지됩니다.

## 개발

개발할 때 `tern plugin link ./packages/tern-plugin`으로 폴더를 연결하고 `tern plugin unlink horon`으로 해제합니다. Tern은 폴더를 그대로 설치합니다. 별도 빌드나 서비스가 필요 없습니다. 이 폴더에서 `make check`로 Luau 컴파일과 타입 검사, ShellCheck, 임시 설치와 가상 터미널 검사를 실행합니다. Unix 환경에 Tern, Luau, luau-lsp, ShellCheck, make, Python 3.10 이상이 필요합니다. `make smoke`에는 Horon과 데스크톱 세션도 필요합니다. 독립된 Tern 창에서 로컬 시험 서버와 통신합니다.
