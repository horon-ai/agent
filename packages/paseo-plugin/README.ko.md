# Horon과 Paseo

이미 Paseo가 설정된 같은 컴퓨터에서 Horon 릴리스를 설치하면 Horon이
[사용자 지정 ACP 제공자](https://paseo.sh/docs/custom-providers)로 등록된다.
별도 Paseo 플러그인 설치, 전역 플러그인 활성화, TUI 설치, 릴레이 사용은
필요 없다. Paseo가 이미 실행 중이면 직접 `paseo reload`를 실행하거나
Paseo를 재시작한 뒤 제공자 목록에서 **Horon**을 고른다.

Paseo는 Horon의 안정적인 런처를 `[launcher, "acp"]`로 실행한다. JSON-RPC는
표준 입출력을 사용하고 셸이나 TCP 수신기를 추가하지 않는다. Horon 자체의
모델 설정과 승인 정책은 그대로 적용된다. Paseo의 범용 ACP 제공자는 Horon의
시스템 프롬프트 재설정을 적용하지 않으므로 Horon에서 설정한다. 기록과 재개는
각 앱 버전이 협상한 기능에 따라 달라진다.

설치 활성화에 성공한 뒤에만 기존 `$PASEO_HOME/config.json`
(기본 `~/.paseo/config.json`)에 `agents.providers.horon`을 추가한다.
Paseo를 설치하거나 홈을 새로 만들지 않고, 자격 증명·플러그인·네트워크 설정을
바꾸지 않으며 데몬을 실행하거나 다시 로드하지 않는다. 기존 Horon 설정과
명시적으로 비활성화한 항목도 건드리지 않는다. 잘못된 파일이나 심볼릭 링크는
유지하고, 기록 오류가 Horon 설치 실패가 되지 않는다. 원자적 교체 직전에
원본을 다시 비교하지만, Paseo와 공유 잠금은 없으므로 동시 편집은 피한다.

`HORON_NO_PASEO=1` 또는 `HORON_NO_SETUP=1`로 끌 수 있다. CI에서는
기본적으로 실행하지 않는다. 원격 데몬은 해당 호스트에 Horon을 설치한다.
Paseo를 나중에 설치했다면 설정이 존재하는 상태에서 Horon을 다시 설치하거나,
Paseo 문서에 따라 사용자 지정 ACP 제공자를 추가한다.

검증은 격리된 Paseo 데몬에서 `paseo provider diagnostic horon --json`으로
등록을 확인하고, 정상 작업 시작·중단·재개를 따로 확인한다. 설정 파일 기록만
성공했다고 모델이나 UI까지 작동한다고 보지 않는다.
