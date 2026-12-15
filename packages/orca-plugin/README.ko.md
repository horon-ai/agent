# Orca용 Horon

## Orca 플러그인 없이 사용하기

터미널이 실행되는 머신에 [Horon과 TUI](https://agent.horon.ai/reference/release/install)를 설치한다. Orca의 작업공간에서 터미널을 열고(에이전트를 고르는 화면이면 **Blank Terminal** 선택) `horon`을 실행한다. 현재 디렉터리의 최근 세션을 다시 열려면 `horon --continue`, 세션을 골라 열려면 `/resume`을 사용한다.

프로그램 상태를 지원하는 Orca 창에서는 Horon이 [OSC 7501](https://github.com/stablyai/orca/blob/v1.4.310/src/main/agent-hooks/README.md)로 실행 중, 입력 대기, 완료, 오류를 표시한다. 현재 창을 로컬에서 감지하므로 플러그인, 인증 정보, 소켓 호출, 외부 설정이 필요 없다. 상태와 진행률, 입력 대기 종류만 보내며 프롬프트, 도구 인자, 세션 ID, 오류 문구는 보내지 않는다. `tui.toml`의 `[terminal]` 아래에 `program_status = false`를 설정하거나 `HORON_TUI_TERMINAL_PROGRAM_STATUS=false`로 끌 수 있다.

SSH·WSL에서는 터미널이 실행되는 머신이나 게스트에 Horon을 설치한다. 자동 상태 표시는 Orca 창의 식별자가 Horon에 전달되어야 동작하므로, 터미널 안에서 직접 다시 SSH에 접속하면 안 될 수 있다. Orca의 **New Agent** 목록, 구조화된 Chat UI, 관리형 훅, Orca 자체 세션 복구·기록은 이 연동으로 제공되지 않는다.

## 선택 사항: 명령 팔레트 플러그인

기존 플러그인은 아래 명령을 Orca 명령 팔레트에 추가한다. 각 명령은 새 탭을 열고, 기존 터미널에서 실행 중인 작업은 건드리지 않는다.

| 명령 | 실행 내용 | 결과 |
| --- | --- | --- |
| **Horon: New Session** | `horon` | 새 대화형 세션을 시작한다. |
| **Horon: Continue Last Session** | `horon --continue` | 현재 작업 디렉터리에서 최근에 저장한 세션을 다시 연다. |

## 선택 플러그인 불러오기

1. 호스트 API 1.7 이상을 지원하는 Orca 데스크톱을 사용한다. 매니페스트의 최소 버전은 `1.4.259`다. 작업공간 터미널에서 `horon`으로 TUI가 열리는지 확인한다. SSH나 WSL을 포함해 터미널이 실행되는 환경에 [Horon과 TUI](https://agent.horon.ai/reference/release/install)를 설치한다. `HORON_NO_TUI`는 설정하지 않는다.
2. **Settings → Plugins**에서 플러그인을 켠다. **Development folders…**에 `orca-plugin.json`이 들어 있는 폴더를 추가한다. 이 저장소에서는 `packages/orca-plugin`이다. 별도 빌드나 패키지 설치는 필요 없다.
3. 워커 코드를 검토하고 `local.horon`을 활성화한다. 작업공간을 열고 명령 팔레트에서 **Horon**을 검색한다. 제거하려면 설정에서 개발 폴더를 삭제한다.

다른 탭에 머물러 있으면 새 **Horon** 탭을 선택한다. 터미널이 열려도 명령 실행에 실패할 수 있으므로 탭에서 오류를 확인한다. 저장된 세션이 없으면 **New Session**을 사용한다. 다른 세션을 선택하려면 Horon에서 `/resume`을 입력한다.

## 권한과 지원 범위

원격 작업공간에서도 Orca의 `trusted-worker`는 데스크톱 사용자 권한으로 샌드박스 없이 실행된다. 활성화하기 전에 `worker.mjs`를 확인한다. 워커는 현재 작업공간 조회(`workspace:read`), 고정 명령으로 터미널 열기(`terminal:send`), 해당 터미널로 이동(`workspace:write`) 권한을 요청한다. 작업공간 ID는 Orca에 전달한다. 경로나 프롬프트를 셸 명령에 넣지 않는다.

이 플러그인은 [터미널 API](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-host-api.md)를 사용한다. Orca의 `agentHarnesses`는 아직 예약된 항목이다. Orca 내장 채팅 목록, 상태 훅, 에이전트 기록에는 Horon이 추가되지 않는다.

## 검증과 배포

Orca CLI가 설치된 환경에서 이 폴더로 이동해 `orca plugin validate .`와 `orca plugin test .`를 실행한다. 테스트는 Orca의 `orca/testing` 호스트를 사용한다. 데스크톱에서는 작업공간에서 새 세션을 열고 대화를 저장한 뒤 종료한다. 같은 작업공간에서 이어하기를 실행하고, 기존 터미널이 바뀌지 않았는지 확인한다.

[커뮤니티 목록](https://orca.dev/plugins?publish=1)에 등록하려면 [제작 가이드](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-authoring.md)를 참고한다. 이 폴더를 별도 공개 GitHub 저장소의 루트로 사용하고 `orca-plugin` 토픽과 매니페스트 버전에 맞는 `vX.Y.Z` 태그를 붙인다. 에이전트 저장소의 릴리스 태그는 Horon 자체 배포에 사용한다.
