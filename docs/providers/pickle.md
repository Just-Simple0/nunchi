# Pickle 어댑터 설계 (P1)

상태: 사용자 확인 완료(2026-12-19) · 작성 2026-12-19 · 근거: oheasy `90356628` (`skills/oheasy/references/protocol.md`, `rust/src/api.rs`·`core.rs`·`store.rs`·`secret.rs`·`confirm.rs`)

## 현재 상태: 비공개 경로 로그인 차단 (2026-12-19)
- 2026-12-19부터 Pickle 백엔드가 새 로그인을 막아. `POST /api/login-sessions/phone-code`(SMS)와
  `POST /api/login-sessions`(Kakao `id_token`)가 최신 배포 빌드(202612041038)로 보내도 `401 {"detail":"app_proof_required"}`를 돌려줘.
  `POST /api/login-sessions/refresh`는 app proof를 요구하지 않아(가짜 토큰에는 `401 session_not_found`).
  더미 번호와 더미 토큰으로만 확인했어.
- 그래서 새 세션을 만들 수 없어. `docs/plan.md` 전환 규칙 2(로그인 차단)를 적용해서 비공개 경로를 막힌 경로로 봐. P1은 완료되지 않은 상태로 남아.
- app proof나 기기 증명(attestation)을 만들거나 위조하거나 얻어 오는 시도, 폰 앱에서 토큰을 빼내는 시도는 하지 않아.
- 어댑터 코드는 남겨 둬. 이미 발급된 세션이 있다면 이론상 쓸 수 있지만, 지금은 세션을 만들 방법이 없어.
  `app_proof_required`(그리고 `app_proof|attest|device_check|integrity`가 들어간 코드)는 `ApiError::LoginBlocked`로 분류해.
  로그인 CLI는 이 사유를 그대로 보여 주고, refresh나 polling 중에 이 코드가 오면 kill switch가 경로를 꺼.
- 대체 경로: Pickle inbox. Pickle은 MCP 서버를 등록할 수 없어서, Pickle 예약 작업이 셸에서 nunchi REST inbox를 호출해 일을 가져가고 답을 제출해.
  Duet처럼 inbound라서 nunchi가 Pickle을 깨울 수 없어. 설계는 `docs/providers/pickle-inbox.md`(`docs/plan.md` P2b)야.

> **약관 위험:** Pickle 약관 제8조는 앱 밖에서 서비스에 접근하는 것을 금지해. 이 어댑터는 비공개 앱 API를 쓰고,
> 위험은 본인 계정으로 감수해. 정지 신호를 받으면 바로 끄고, 다시 켤 때는 사람이 확인해.

## 1. 위치와 출처
- `crates/providers/src/pickle/`
  - `api.rs`: HTTP 클라이언트(`reqwest`). 앱 헤더 프로필과 오류 분류를 담당해.
  - `session.rs`: 로그인, 토큰 회전, Keychain 저장을 담당해.
  - `room.rs`: 방 찾기, delta 커서, 메시지 정규화를 담당해.
  - `cards.rs`: 승인 카드 키, 카드 상태의 뜻, provider_state `cards` 맵(열린 카드 기억)을 담당해.
  - `mod.rs`: `Provider` 구현, 대기열, 완료 판정을 담당해.
- oheasy(MIT)에서 옮기는 것: 헤더 프로필, 경로, `normalize`·`clean`, `still_working` 규칙, scrub 규칙, `security -i` 사용법.
  oheasy가 openpickle(MIT)에서 가져온 사실(헤더, Kakao 공개 앱 키)도 같이 고지해.
  - 옮긴 파일 머리에는 원본 경로와 MIT 고지를 남기고, `THIRD_PARTY_NOTICES.md`에 기록해.
  - pickle-cli(AGPL) 코드는 쓰지 않아.
- 앱 버전·빌드는 기본값을 코드에 두고, 설정 `[agents.pickle] app_version/app_build`로 바꿀 수 있게 해.
  CloudFront HTML 403이 나면 이 설정을 바꾸라고 안내해.

## 2. 로그인과 Keychain
- CLI 명령
  - `nunchi login pickle --phone`: 번호 입력 → SMS 요청 → 인증번호 입력 → 세션 발급.
    번호는 터미널에서 물어 봐. 명령줄에는 받지 않아. 프로세스 목록과 셸 히스토리에 남기 때문이야.
    인증번호는 다른 로그인처럼 화면에 보이지 않게 입력받아서 대화형 터미널이 필요해.
  - `nunchi login pickle --kakao`: PKCE → 브라우저 → 리다이렉트 → `id_token` → 세션 발급
  - `nunchi logout pickle`: revoke → Keychain 항목 삭제
- 카카오로 가입한 번호는 SMS 로그인이 `409 phone_taken(method=kakao)`로 막혀.
  카카오 경로는 oheasy처럼 `kakao<키>://oauth` 스킴 처리기를 잠깐 바꿔야 해(`handler.rs` 참고).
  가입 방식을 아직 모르니 둘 다 구현해(결정 2026-12-19). SMS를 먼저 시도하고, `409 phone_taken(method=kakao)`가 오면 `--kakao`를 쓰라고 안내해.
- 로그인은 CLI 프로세스에서 실행하고 결과는 Keychain에만 써. 데몬은 IPC로 로그인 데이터를 받지 않아.
  인증번호와 전화번호는 어디에도 저장하지 않아.
- Keychain 저장
  - 방법: `/usr/bin/security -i`에 표준 입력으로 base64 값을 넘겨(oheasy 방식, 명령줄 인자에 싣지 않음).
  - `keyring` 크레이트는 쓰지 않아. 서명하지 않은 개발 빌드는 빌드할 때마다 서명이 바뀌어서 허용 창이 반복해서 떠.
    `security`는 Apple이 서명한 도구라 처음에 "항상 허용"을 누르면 다시 묻지 않아. P8에서 서명 빌드로 다시 확인해.
  - **접근 범위:** 항목을 만든 도구가 `security`라서, Keychain이 잠겨 있지 않으면 같은 macOS 사용자의 다른 프로세스도
    `security`로 묻지 않고 읽을 수 있어. Keychain은 다른 사용자와 디스크 유출은 막지만, 같은 사용자로 실행된 프로그램은 막지 못해.
    이 저장 방식을 함께 쓰는 다른 비서의 쿠키·토큰·키도 마찬가지야.
  - 항목: service `nunchi`. 값은 `{login_session_token, user_id, origin}` JSON이야.
  - 백엔드에 묶기: account는 운영 주소일 때만 `pickle-session`이고, 루프백 테스트 서버는
    `pickle-session@127.0.0.1:18765`처럼 주소에서 만든 다른 account를 써. 로그인·refresh·로그아웃이 모두 같은 규칙을 써서
    루프백 실행은 운영 세션을 읽거나 덮어쓰지 못해. 값 안의 `origin`이 현재 백엔드와 다르면
    토큰을 보내지 않고 "different backend" 오류를 내. `origin`이 없는 예전 항목도 읽지 못하니 다시 로그인해.
    로그아웃은 이런 항목을 revoke 없이 지워.
  - JWT(약 5분짜리)는 메모리에만 둬.
  - Keychain에 쓸 수 없으면 명시적인 오류를 내. 파일로 대체해서 저장하지 않아.
- 토큰 회전: refresh 응답의 새 `login_session_token`을 바로 Keychain에 쓰고, 다시 읽어서 확인해.
  - CLI 로그인과 데몬 refresh가 겹치지 않게 `$NUNCHI_HOME/pickle-session.lock`(flock)으로 잠가.
  - 데몬은 refresh할 때마다 Keychain에서 최신 토큰을 다시 읽어. 그래서 새로 로그인한 세션이 바로 반영돼.

## 3. 보내기와 응답 polling
- 방: `GET /api/sync`에서 `kind:"character"`인 방을 찾아 provider_state(`room`)에 저장해.
  character 방이 없으면 다른 방(DM 등)으로 대체하지 않고 `Pickle sync returned no character room`으로 실패해.
- 커서: 처음에는 `after_seq=0&limit=1`로 `head_seq`를 받아 와. 과거 대화는 가져오지 않아.
  커서와 카드 상태는 원장의 프로바이더별 key-value 테이블에 저장해(core 범용 `provider_state`).
- **직렬화:** Pickle은 방이 하나이고 `seq`가 비어 와서, 보낸 순서로만 답을 짝지을 수 있어.
  - 어댑터 안의 `tokio::Mutex`로 한 번에 작업 하나만 처리해.
  - 나머지 작업은 `Delivered` 전에 대기하면서 `Progress("앞 작업 대기 중")`을 한 번 남겨.
- 흐름: `POST /messages {text, client_msg_id}` → `Delivered` → 3초마다 delta 조회 → 새 항목을 정규화해서 처리해.
  - 내 에코(`user` 역할에서 본문이 같은 것)는 버려.
  - `subagent`는 `Progress`로 남겨.
  - `assistant`는 답 목록에 모아.
- 완료 판정(oheasy와 같음):
  - 답이 있고, 마지막 변화 뒤 15초 동안 조용하고, `still_working`이 아니면 `Reply(합친 답)`으로 완료해.
  - "정리해 올게"처럼 예고만 한 경우에는 계속 기다려.
  - 전체 상한은 설정값(기본 30분)이야. 넘으면 `Failed("timeout")`로 끝내.
    늦게 온 답은 다음 작업을 보내기 전에 개수만 history에 남기고 내용은 저장하지 않아(#67). 내용은 Pickle 앱에서 봐.
- 일시 오류: GET 조회가 네트워크 오류나 502·503·504로 실패하면 polling 간격만큼 쉬고 최대 3번 다시 시도해. 그래도 안 되면 작업을 실패로 끝내고 경로는 켜 둬.
  `POST`(보내기, 토큰 refresh)는 이미 처리됐을 수 있어서 다시 보내지 않아.
- 응답 본문은 16 MiB까지만 읽어. 성공 응답이 이보다 크면 다시 시도하지 않고 실패해. 거절 응답이 이보다 크면 본문을 버리고 상태 코드로만 분류해(5절).
- 응답 본문은 신뢰하지 않는 데이터야. 원장에 쓰기 전에 제어문자를 지우고(sanitize) 토큰을 가려(scrub_tokens).
  MCP로 내보낼 때 쓰는 fence는 P2에서 붙여.

## 4. 승인 카드
- `agent_request`(choice/card/otp)를 감지하면 이렇게 처리해.
  - 카드를 원장 승인 테이블에 기록해(범용 `approvals`: agent, task, kind, 질문, 선택지, 상태).
  - 작업 상태를 바꿔: choice는 `input_required`, card·otp는 `awaiting_approval`.
  - `card_states` 변화(answered/expired/superseded)를 계속 반영해.
  - 카드가 답을 받으면 polling을 이어가고, 같은 15초 규칙으로 완료해.
  - 6시간이 지나면 카드를 만료로 처리하고 작업을 실패로 끝내.
- **열린 카드가 있으면 보내지 않아(2026-12-20).** 채팅 메시지가 카드의 답으로 읽힐 수 있어서야.
  - `Room::fetch`가 본 열린 `agent_request`를 provider_state `cards` 맵에 `pending`으로 저장해.
    이 항목은 백엔드의 `card_states` 종료 상태(answered/expired/superseded)만 덮어써.
    작업 안의 6시간 로컬 만료로는 지워지지 않아.
  - 보내기 전에 저장된 카드 중 `pending`이 하나라도 있으면 이렇게 해.
    그 카드의 승인 요청을 현재 작업으로 다시 기록하고, 보내지 않은 채 작업을 실패로 끝내.
    이전 작업에서 본 카드, 로컬 만료된 카드, 데몬 재시작 뒤의 카드도 마찬가지야.
    `card_states`로만 아는 pending 카드는 대체 질문으로 기록해.
  - 보내지 않고 실패한 작업의 승인 행은 core가 실패 시점에 `closed`로 바꿔. 같은 카드를 다시 기록한
    다음 작업이 그 행을 가져가.
  - 나중에 `card_states`가 그 카드를 닫으면 다음 작업이 `ApprovalResolved`를 남겨.
    core는 그 작업이 가진 pending 행만 닫아. 이전 작업의 `closed` 행은 그대로 두고 이 이벤트는 history로만 남아.
  - `card_states`로만 알던 카드의 메시지가 나중에 오면 대체 질문을 실제 질문으로 바꿔.
  - 카드 키는 seq를 써. seq가 없으면 짧은 식별자 형태의 id를 쓰고,
    그 규칙에 맞지 않는 id는 `h-` + sha256 앞 16자리 hex로 바꿔.
    카드를 버리지 않아. `card_states`도 같은 규칙으로 키를 만들어.
  - 저장된 카드 맵을 읽을 수 없으면 보내지 않고 실패해(fail-closed).
  - `Room::fetch`는 카드 맵을 먼저 저장하고 그다음에 커서를 옮겨. 카드 저장이 실패하면 커서는 그대로라서
    다음 조회가 같은 카드를 다시 받아.
  - 백엔드가 끝내 닫지 않는 pending 카드는 지금은 provider_state의 `cards` 맵을 직접 고쳐야만 지울 수 있어.
    실제 계정에서 이런 카드가 생기는지와 복구 절차는 8절 검증 항목이야.
- **P1 범위(결정 2026-12-19):** 감지, 기록, `nunchi approvals` 목록까지만 해. 목록에는 질문과 선택지가 나오지 않아. 답은 사람이 폰의 Pickle 앱에서 직접 해.
  CLI로 답을 보내는 기능은 P7 대시보드 승인함과 같이 설계해. MCP에는 앞으로도 목록 조회만 둬.
- core 변경: `TaskState`에 `InputRequired`, `AwaitingApproval`을 추가하고
  `ProviderEvent::Approval{..}`·`ApprovalResolved`를 추가해. 비서 이름으로 분기하지 않아.

## 5. 실패 신호와 kill switch
| 신호 | 분류 | 동작 |
|---|---|---|
| `403 account_suspended`, 경고·기능 제한 응답, 본문 어디든 정지 단어가 있는 응답 | 정지 신호 | 경로를 자동으로 끄고 진행 중 작업을 실패 처리. 재시도 없음 |
| 대화방 `notice` 항목에 정지 단어가 있음 | 정지 신호 | 위와 같아. 알림은 답으로 기록하지 않고, 같은 delta의 나머지 항목은 기록한 뒤 끔(보내기 전에 쌓인 비서 메시지는 개수만) |
| `401/403/423/429/451` 중 허용 목록에 없는 것(모르는 코드, 코드 없음, JSON 아닌 본문) | 정지 신호(fail-closed) | 위와 같아 |
| CAPTCHA, 로그인 차단, `401 app_proof_required` | 로그인 차단 | 경로를 끄고 사람이 확인. 로그인 CLI는 차단 사유를 그대로 보여 줌 |
| `401 session_not_found`(허용 목록) | 인증 필요 | 작업을 실패 처리하고 `nunchi login pickle` 안내. 경로는 켜 둠 |
| `phone_taken`(허용 목록) | 로그인 안내 | 로그인 CLI가 `--kakao`를 안내 |
| 네트워크 오류, 502·503·504(본문에 정지·로그인 차단 단어가 없을 때) | 일시 장애 | GET만 최대 3번 재시도(3절). 경로는 켜 둠 |
| CloudFront HTML 403 | 프로토콜 깨짐 | 작업을 실패 처리하고 빌드 설정 안내. 1일 안에 복구하지 못하면 사람이 전환 결정 |

- core 범용 구조: 어댑터는 `ProviderError::Blocked { reason }`을 돌려줘.
  - Hub는 원장 `routes(agent, transport, enabled, reason, at)`에 그 경로를 끈 것으로 기록해.
  - 끈 뒤에 오는 `submit`은 "route disabled" 오류로 즉시 거절해.
  - 다시 켜는 건 `nunchi route enable pickle`로만 해. TTY에서 사유를 보여 주고 `yes`를 직접 입력해야 해.
  - MCP에는 다시 켜는 도구를 두지 않아.
- 분류는 허용 목록 방식이야. 알려진 코드(`session_not_found`, `phone_taken`)만 자기 뜻을 유지하고, 나머지 거절은 정지 신호야.
  본문 전체(키와 문자열 값, `error.code` 같은 중첩 포함)를 정지·로그인 차단 단어로 검사해.
  정지 단어에는 영어 단어와 함께 한국어 `정지|제한|차단|경고`도 들어 있어(2026-12-20).
  같은 규칙을 대화방 항목의 `notice`에도 적용해. 해당하면 `Room::fetch`가 카드와 커서를 저장하고, 알림을 뺀 delta에 찾은 단어(`suspended`)를 담아 돌려줘.
  커서가 이미 지나가서 다시 가져올 수 없으니, 호출부가 그 delta의 진행·승인·카드 닫힘을 평소처럼(보내기 전에 쌓인 메시지는 개수만) 기록한 다음 `Blocked`를 돌려줘.
  프롬프트를 보낸 뒤 폴링 중에 `Blocked`로 끝나면(알림이든 응답 분류든), 그때까지 받은 답을 `[정지 전 받은 답]` 진행 이벤트 하나로 남겨.
  비서의 일반 답변 문장은 검사하지 않아.
  사유에는 짧은 코드나 규칙이 찾은 단어만 남기고 본문 문장은 남기지 않아. refresh도 같은 분류를 그대로 쓰고, 인증 필요로 뭉개지 않아.
- 같은 어댑터에서 진행 중인 다른 작업도 정지 신호를 공유해서 함께 멈춰. 어댑터 래치는 한 번 올라가면
  사람이 경로를 다시 켜기 전까지 내려가지 않고, 모든 보내기를 `Blocked`로 거절해. Hub가 차단을 원장에 쓰기 전에
  경로 검사를 통과한 작업도 여기서 막혀. `Hub::enable_route`가 원장에 커밋한 뒤 범용 훅
  `Provider::route_enabled`를 부르고, Pickle은 그때 래치를 내려.
- 데몬이 멈추는 중에 작업이 `Blocked`로 끝나도 경로를 끄고 그 사유로 실패를 기록해.
  정지 신호를 봤지만 아직 `Blocked`를 돌려주지 못한 작업이 종료로 취소돼도 똑같이 경로를 꺼.
  종료는 15초 안에 정리해. 그 안에 원장에 쓰지 못한 차단은 아래의 표식 파일에 남기고, 끝내지 못한 작업은 로그에 적어. 그 작업은 다음에 시작할 때 실패로 기록하고 다시 보내지 않아.
  그래도 끝나지 않는 게 있으면 신호를 받고 20초 뒤에 프로세스를 강제로 끝내. 그 직전에도 남은 차단을 표식 파일에 써.
  15초 안에 깨끗하게 끝나면 `daemon.lock`을 바로 풀어. 아니면 프로세스가 끝날 때까지 쥐고 있어서, 그 전에 새 데몬을 띄우면 `a daemon is already running` 오류가 나와. 남은 일이 새 데몬의 작업을 건드리지 못하게 하려는 거야.
- 원장이 차단 기록을 거부하면(예: 디스크 오류) 오류 로그를 남기고, 홈에 표식 파일
  `route-block.<transport>.<비서>.json`(0600, fsync)을 써. 내용은 원장의 차단 행과 같은 사유와 시각이야.
  그 비서의 submit은 계속 거절하고, submit이 올 때마다 원장에 다시 써 봐. 성공하면 표식 파일을 지워. 지우지 못하면 경고만 남기고, 다음에 시작할 때 다시 읽어 원장의 차단과 합쳐.
  - 데몬은 시작할 때 작업을 받기 전에 등록된 비서의 현재 경로에 해당하는 표식 파일을 읽어 원장에 옮겨. 원장이 또 거부하면
    표식 파일을 두고 계속 막아. 지금 쓰지 않는 경로의 표식 파일은 그 경로로 시작할 때까지 그대로 남아.
  - 표식 파일을 읽을 수 없거나 내용이 깨졌거나 일반 파일이 아니면(심볼릭 링크는 따라가지 않아) 그 경로만
    "a saved route block could not be read"라는 사유로 막아. 다른 비서는 그대로 동작해.
  - 표식 파일도 쓸 수 없으면 메모리에서만 막고 submit마다 둘 다 다시 시도해. `nunchi route list`에 `not persisted`가
    붙은 동안에는 데몬이 재시작하면 차단이 사라질 수 있어.
  - 어느 경우든 `nunchi route list`는 `disabled`로 보여 주고, `route enable`로 같은 확인 절차를 거쳐 풀어.
    표식 파일을 지우지 못하면 `route enable`은 파일 경로가 담긴 오류로 끝나고 경로는 계속 막혀 있어.
- 원장에서 경로 상태를 읽을 수 없으면 `route list`는 `unknown`으로 보여 주고 submit을 거절해. 이 상태는 `route enable`로 풀 수 없어.

## 6. transport 교체 구조
- 설정 파일은 `$NUNCHI_HOME/config.toml`이야.
  ```toml
  [agents.pickle]
  transport = "private"   # P6 이후 "slack"
  ```
- `nunchi_providers::build(&config)`가 비서 id별로 transport 구현 하나를 골라 등록해.
  비서 id(`pickle`)는 그대로 두고 경로만 바꿔. core·cli는 id와 `Capabilities.transport`만 봐.
- kill switch는 경로를 끄기만 해. Slack 경로(P6)가 생기기 전에는 자동으로 다른 경로로 바꾸지 않아.
  P6 이후의 전환도 사람이 확인한 뒤 설정을 바꾸는 방식이야.
- Pickle capabilities: `delivery=Poll`, `transport=Private`, `wakeable=true`, `files=false`, `approvals=true`.

## 7. 함께 고칠 P0 후속 과제
- 동기 SQLite: Hub와 기록기의 원장 호출을 `spawn_blocking`으로 옮겨. polling이 늘어나면 런타임이 막힐 수 있어.
- 종료 뒤 `EventSink::emit`이 Ok를 반환하는 문제: 기록하지 못했으면 `SinkClosed`를 돌려줘.
  polling 루프가 이 값을 보고 멈춰.
- 나머지(전역 watch, backpressure, 연결 타임아웃, history 크기, 종료 테스트)는 P2 전에 따로 처리해.

## 8. 검증
- 단위·통합 테스트: 로컬 가짜 HTTP 서버로 검증하고, 테스트용 base URL은 설정으로 바꿔.
  다음을 확인해: 토큰 회전 저장, 에코 거르기, 15초 완료·예고 연장, 카드 상태 전이, 정지 신호를 받은 뒤 submit 거절, 401·HTML 403 분류.
  Keychain은 테스트에서 메모리 구현으로 바꿔 끼워.
  음성 경로(`tests/pickle/guards.rs`): 모르는 거절의 차단 처리, 래치가 경로 검사를 앞지른 작업을 막는지,
  열린 카드가 있을 때 보내지 않는지(`card_states`로만 아는 카드 포함), 대화방 정지 공지가 경로를 한 번만 끄는지,
  다른 백엔드의 세션을 보내지 않는지.
- 실제 계정 확인 항목: 백엔드가 닫지 않는 pending 카드가 생기는지. 생기면 지금은 provider_state `cards` 맵을
  직접 고쳐서 복구해야 하니 복구 명령을 따로 설계해.
- 실제 계정 검증(완료 조건): 사용자가 로그인 → `nunchi ask --wait pickle "..."` → 원장에 기록됐는지 확인.
  인증번호 입력이 필요해서 사용자와 같이 해.

## 구현 메모: 설계와 다른 점 (2026-12-19)
- 파일 나누기: 파일당 250줄 기준을 지키려고 `api`·`session`·`room`·`mod` 외에 `keychain`(보관소), `text`(sanitize·scrub),
  `settings`(설정 키), `turn`(완료 판정), `login`·`kakao`·`handler`(로그인)로 나눴어.
- 설정 키: `app_version`, `app_build`, `poll_interval_secs`, `quiet_secs`, `max_wait_secs`, `card_ttl_secs`, `base_url`.
  `base_url`은 운영 주소나 http 루프백만 받아. 설정을 고쳐서 토큰을 다른 곳으로 보내지 못하게 하려는 거야.
  모르는 키는 데몬 시작 오류야. `nunchi_providers::build`에 `home` 인자를 더했어(잠금 파일 위치 때문).
- 로그인 디스패치: `nunchi login <agent> [옵션]`은 `nunchi_providers::login`이 처리해. 로그인이 없는 비서는 "unsupported" 오류를 돌려줘.
  로그인도 `[agents.pickle]`(private일 때)의 앱 버전·주소 설정을 따라.
- Kakao 처리기 전환: oheasy는 CoreFoundation FFI를 쓰지만, unsafe 코드 없이 하려고 JXA(`osascript`)로
  `LSCopyDefaultHandlerForURLScheme`·`LSSetDefaultHandlerForURLScheme`을 불러. 처리기 앱은 `$NUNCHI_HOME/NunchiKakaoLogin.app`이야.
  리다이렉트 주소는 `$NUNCHI_HOME/kakao-redirect.txt`(0600)에 잠깐 쓰고, 읽은 뒤 바로 지워.
  이전 처리기는 `kakao-handler.txt`에 기록해. 로그인이 중간에 끊기면 다음 로그인에서 되돌려. 주소를 붙여 넣는 방법도 같이 받아.
- 정지 신호 공유: 세대 카운터를 쓰다가 보안 리뷰(2026-12-19)에서 경쟁 조건이 나와서 고정 래치로 바꿨어(5절).
  래치는 재시작이 아니라 `route enable`로 풀려.
- 정지 신호 분류: 본문 어디든 `suspend|banned|block|restrict|captcha|warning|locked|disabled|terminated|limit`가
  들어 있으면 HTTP 상태와 상관없이 정지 신호로 봐. 거절 상태 코드는 허용 목록 밖이면 모두 정지 신호야(5절).
  오탐이면 사람이 다시 켜면 되고, 놓치면 계정이 위험해서야. 실제 코드 목록은 실계정에서 확인해야 해.
- 열린 카드: 따라잡기 조회만 보지 않아. 모든 조회가 본 열린 카드(`agent_request`와 `card_states`의 pending)를
  provider_state `cards` 맵에 저장하고, 보내기 전에 이 맵에 pending이 남아 있으면 보내지 않아(4절).
  카드를 이번 작업의 승인으로 기록하고, "앱에서 먼저 답하라"는 사유로 실패해.
- 카드 키: `seq`가 없을 때만 `id`를 써. 64자 이하의 영문·숫자·`-`·`_`가 아닌 id는 버리지 않고 `h-` + sha256 앞 16자리 hex로 바꿔(4절).
- 늦은 답: 시간 초과 뒤에는 polling을 멈춰. 계속하면 직렬화가 깨져서야. 대신 다음 작업이 보내기 전에 쌓인 메시지를
  먼저 읽어서 넘겨. 그래서 늦은 답이 다음 작업의 답으로 섞이지 않아.
  이때 비서 메시지(작업 위임과 공지 포함)는 개수만 Progress로 남기고 내용은 저장하지 않아(#67). 늦은 답인지 앱에서 나눈 대화인지
  구분할 수 없어서야. 내용은 Pickle 앱에서 봐. 정지 공지 검사와 승인 카드 기록은 그대로 해.
- 승인 카드와 전체 상한: 카드가 열려 있는 동안은 `max_wait`을 세지 않아. 카드가 닫히면 그때부터 상한을 다시 잡아.
  카드 TTL(6시간)이 전체 상한(30분)보다 길어서, 그렇게 하지 않으면 카드 만료 규칙이 동작하지 않아.
  그래도 승인 요청·해제와 자체 안내는 작업 처음부터 합쳐서 [별도 한도](../plan.md#진행-기록-한도)를 넘으면 실패해.
  앞 작업 대기와 미저장 메시지 수는 자체 안내야. 작업 위임 이름과 정지 전에 받은 답은 비서가 쓴 내용이라 진행 글로 세.
- JWT: 응답의 `exp`를 읽지 않고 발급 시각부터 300초로 봐. 만료 60초 전에 갱신해. `user_id`는 문자열로 저장해.
- `SinkClosed`: Hub가 종료할 때 send 작업을 abort하므로 core 밖 테스트로는 이 경로를 만들 수 없어. polling 루프는 emit 오류를 `?`로
  돌려줘서 멈추고, 테스트는 종료 뒤 polling이 멈추고 대기열이 풀리는지로 확인해.

## 9. 작업 나누기(워커)
1. core 범용 변경: 상태, 승인, routes, provider_state, `Blocked`, `spawn_blocking`, emit 수정 + `nunchi route|approvals` + config 로딩.
2. Pickle 어댑터: api/session/room/mod, Keychain, 로그인 CLI. 1번의 인터페이스에 맞춰 작업해.
3. 코디네이터가 직접 검증하고 실제 계정으로 확인한 뒤 PR을 열어.
