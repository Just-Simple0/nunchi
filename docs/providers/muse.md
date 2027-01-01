# Muse 어댑터 설계 (P3)

상태: 사용자 확인 완료(2026-12-22) · 작성 2026-12-22 · 근거: oheasy `v0.7.1` (`4017930`)
(`rust/src/muse/{mod,auth,gateway,noise,wire}.rs`, `rust/src/muse_cli.rs`, `cookies.rs`, `confirm.rs`, `CHANGELOG.md` 0.6.0)
oheasy `skills/oheasy/references/protocol.md`에는 Pickle만 나와. Muse 프로토콜은 코드와 주석(oheasy 내부 명세 §1~§6 인용)이 유일한 근거야.

> **약관 위험 (높음):** Muse Supplemental Terms(https://muse.ai/terms)는 "Restrictions"에서 Meta 이용약관과 Meta AI 약관이 허용하지 않는 이용을 금지해.
> Meta 이용약관(https://www.facebook.com/terms)은 사전 허가 없이 자동화된 수단으로 접근하는 것과 허가 없는 역분석을 금지해.
> Muse 약관의 분쟁 조항도 "자동화된 방식 등 승인되지 않은 방식의 서비스 이용"을 따로 적어 두었어.
> 이 어댑터는 공개되지 않은 웹 내부 통신(쿠키 → hatch 토큰 → Noise 게이트웨이)을 다시 구현하는 방식이라 이 조항들에 걸려.
> 위반하면 경고·strike·기능 제한·정지를 받을 수 있어(Muse 약관 "Enforcement, Termination and Suspension").
> 위험은 본인 계정으로 감수해. 본인 계정·본인 용도로만 쓰고 대량 전송이나 자동 반복 전송은 하지 않아. 정지 신호를 받으면 바로 끄고, 다시 켤 때는 사람이 확인해.
> 기존 기록(`PROJECT_CONTEXT.md` 33행의 "전면 금지 조항은 확인되지 않음")은 이 조사로 정정해야 해.

## 0. 결정 (2026-12-22, 사용자 확인)
1. **경로:** 약관 위험을 본인 계정으로 감수하고 비공개 경로(`transport = "private"`)부터 만들어.
   공식 경로(9절의 커스텀 커넥터, inbound)는 Muse를 깨울 수 없어서 후보로만 남겨 둬.
2. **로그인:** 쿠키 붙여넣기만 지원해. 브라우저 쿠키 자동 가져오기는 만들지 않아(2절).

## 1. 위치와 출처
- `crates/providers/src/muse/` (Pickle과 같은 구성, 파일당 250줄 기준)
  - `auth.rs`: muse.ai HTTP 인증 체인과 오류 분류. `reqwest`, 리다이렉트를 따라가지 않음.
  - `noise.rs`: `Noise_XX_25519_AESGCM_SHA256` 개시자(initiator). `snow`를 써.
  - `wire.rs`: protobuf 메시지(손으로 선언한 `prost` derive), 48 KiB 조각 나누기와 재조립(메모리 상한 포함).
  - `gateway.rs`: WSS 업그레이드(`tokio-tungstenite`, rustls 인증서 검증만 허용), 핸드셰이크, 핀 확인, Noise 위의 내부 RPC.
  - `session.rs`: Keychain에서 쿠키를 읽고, access/hatch 토큰을 메모리에 캐시하고, VM 깨우기를 처리.
  - `chat.rs`: `/chat/stream` 보내기, `/chat/history` 커서, 답 판정.
  - `approvals.rs`: sentinel `/approvals` 감지와 원장 승인 기록.
  - `mod.rs`: `Provider` 구현, 직렬화, 완료 판정, 래치.
- oheasy(MIT)에서 옮기는 것: 경로와 헤더 묶음, protobuf 필드 번호, 조각 규칙과 상한, Noise 흐름, 핀 회전 처리, 답 판정(`classify`), 승인 카드 매핑.
  옮긴 파일 머리에는 원본 경로와 MIT 고지를 남기고, `THIRD_PARTY_NOTICES.md` oheasy 절에 커밋 `4017930`으로 추가해.
- 새 의존성 후보: `snow`, `prost`, `tokio-tungstenite`(rustls). 버전과 API는 구현할 때 문서로 확인하고 `cargo audit`에 걸리지 않게 해.

## 2. 로그인·세션과 Keychain
- 인증 체인(oheasy `auth.rs`). 모든 요청에 브라우저 헤더 묶음(`User-Agent`, `Origin`·`Referer` `https://muse.ai`, `Sec-Fetch-Site/Mode/Dest`)을 붙여.
  이 헤더가 없으면 403이 나.
  1. `POST https://muse.ai/api/auth/check` (Cookie만, 빈 본문) → `access_token`
  2. `GET /api/session` (Bearer) → `vm_id` (없으면 VM이 재시작 중이라는 `vm_unavailable`, 재시도 대상)
  3. `POST /api/hatch/token {vmAddress:"wss://<vm_id>.metaaivm.com/", vmName}` → hatch 토큰. 실제 수명은 아직 몰라서 15분만 믿어.
  4. 깨우기: `POST /api/hatch/vm/wake {vm_id, retry_count}`
- 로그인 근거는 `hatch_sess` 쿠키 하나야. 쿠키는 발급한 브라우저의 UA에 묶여 있어서 UA를 같이 저장해.
- **CLI 명령:**
  - `nunchi login muse`: TTY에서 muse.ai의 `Cookie` 줄을 에코 없이 받아. 개발자도구에서 복사한 줄이야.
    `hatch_sess`가 있는 쌍만 남기고, 줄바꿈이 있으면 거절해. 체인 1~2를 실제로 불러 확인한 뒤에만 저장해.
    UA는 `--user-agent`로 받고, 기본값은 oheasy와 같은 macOS Chrome UA야.
  - `nunchi logout muse`: Keychain 항목만 지워. 서버에 revoke할 경로는 확인되지 않았어. 브라우저에서 로그아웃해야 쿠키가 무효가 된다고 안내해.
  - 브라우저 쿠키 자동 가져오기(oheasy `cookies.rs`)는 **넣지 않아.**
    Chrome "Safe Storage" Keychain 암호로 다른 앱의 쿠키 DB를 푸는 방식이라, 보안 리뷰 범위가 크고 다른 사이트 쿠키에도 손이 닿아.
- **Keychain**(Pickle과 같은 `security -i` 방식, service `nunchi`)
  - account `muse-session`. 값은 `{cookie, user_agent, origin}` JSON이야.
    `base_url`이 루프백이면 `muse-session@127.0.0.1:<port>`를 써서 운영 항목에 닿지 않게 해.
    값 안의 `origin`이 현재 백엔드와 다르면 보내지 않고 "different backend" 오류를 내.
  - `access_token`과 hatch 토큰은 메모리에만 둬. 만료되면 쿠키로 다시 발급받아.
  - 서버 Noise 정적키 핀은 공개키라 비밀이 아니야. 원장 provider_state의 `pin:sha256:<VM ID의 SHA-256 소문자 hex>`에 둬.
    VM ID에 쿠키 값이나 access·hatch 토큰이 들어 있으면 `protocol: invalid VM id`로 거절해.
  - 쿠키, 토큰, 접속 URL(쿼리에 hatch 토큰이 들어감)은 로그, 오류, 원장에 남기지 않아. 오류 문구는 Pickle의 scrub 규칙을 거쳐.
- 데몬은 IPC로 로그인 데이터를 받지 않아. 다음 연결 때 Keychain을 다시 읽어서 새 쿠키를 반영해.

## 3. 게이트웨이 연결
- `wss://hatch.metaaivm.com` (쿼리: app id `hatch-web`, vm_id, hatch 토큰). TLS 검증을 끄는 경로는 두지 않아.
  평문 `ws://`는 테스트용으로 루프백 `base_url`에만 허용해.
- 업그레이드가 502/503/504로 거절되면 wake를 한 번 보내고 20초 안에서 재시도해. 잠든 VM은 첫 요청에 수십 초가 걸려.
- Noise XX: msg1(빈 페이로드, 서버가 바로 끊으면 nonce 페이로드로 한 번 더) → msg2에서 서버 정적키 확인 → msg3 → 빈 암호 프레임(서버의 1초 idle-close 방지).
  클라이언트 정적키는 접속마다 새로 만들어. 복호화가 실패하면 nonce가 어긋난 거라 그 연결을 버려.
- **서버 키 핀(TOFU):** VM이 잠들었다 깨면 서버 키가 새로 생겨(oheasy 2026-12-11 실측, 정상 동작). 그래서 이렇게 해.
  - 처음 본 키는 저장해.
  - 바뀐 키는 새 키로 다시 고정하고, history에 `Progress("서버 키 회전 <옛 지문 16자>→<새 지문 16자>")`를 남겨.
    기록과 새 핀은 한 원장 트랜잭션으로 저장해(#33). 저장 오류가 나면 옛 핀을 그대로 두고 작업을 실패로 끝내. 다음 작업에서 다시 기록해.
    비서의 진행 글 한도가 차도 회전 안내와 새 핀을 함께 저장해. [승인·자체 안내 한도](../plan.md#진행-기록-한도)를 넘으면 옛 핀을 유지하고 작업이 실패해.
  - 설정 `strict_pin = true`면 바뀐 키에서 멈추고 작업을 실패로 끝내(기본 false).
    기본으로 켜면 VM이 잠들었다 깰 때마다 작업이 실패해서 켜지 않았어. 서버가 진짜인지는 먼저 TLS 인증서로 확인해. 그래서 기본값에서는 키가 바뀐 기록만 남고 막지는 않아.
  - nunchi는 승인 결정을 보내지 않아서(5절) oheasy의 "회전 뒤 10분 확인 강화"는 필요 없어.
- 내부 RPC: `ServiceRequest{service, ServiceFrame{stream_id, ApplicationRequest}}`. 응답 본문은 `/chat/history`와 `/approvals`에서 4 MiB, 나머지는 32 MiB, WS 메시지 하나는 65535+1024바이트까지야.
  502/503이면 GET에만 wake를 한 번 보내고 40초까지 3초 간격으로 다시 시도해.
  `POST /chat/stream`은 이미 처리됐을 수 있어. 한 번만 보내고 502/503이면 `vm_unavailable`로 실패해.
  요청의 마지막 프레임을 쓰기 시작한 뒤에 실패하면(쓰기 실패, 응답 해석 실패, 시간 초과, 거절 포함) 작업 오류에 "the task may have been sent; check the Muse app before sending it again"을 붙여. 다시 맡기기 전에 앱에서 확인해.
  그 전에 난 실패에는 붙이지 않아. 전송이 확인된 뒤(`Delivered`)의 실패에도 없으니, 문구가 없다고 안 보낸 걸로 보지 말고 기록을 봐. 경로를 끄는 사유에는 이 문구를 넣지 않아.
- 연결은 polling마다 새로 맺어(oheasy와 같음). 오래 유지하는 연결은 실계정에서 idle 동작을 확인한 뒤에 검토해.

## 4. 보내기와 응답 polling
- 라우트(daemon 서비스): 보내기 `POST /chat/stream {"items":[{"type":"text","text":…}],"node_id":…,"capabilities":{}}`,
  이력 `GET /chat/history?limit=N`. 응답은 `{"ok":true,"result":{"chat_events":[…]}}`로 감싸져 와.
  `node_id`는 무작위 8바이트 hex로 한 번 만들고 provider_state에 둬.
- **직렬화:** 대화가 하나뿐이야. 어댑터 안의 `tokio::Mutex`로 한 번에 작업 하나만 처리하고, 나머지는 `Progress("앞 작업 대기 중")`을 남기고 기다려(Pickle과 같음).
- 흐름
  1. 연결 → 열린 승인 확인(5절) → `history(limit=1)`로 기준 seq를 읽어. 못 읽으면 보내지 않고 실패해(옛 답을 이번 답으로 오인하는 것 방지).
  2. `chat/stream` 200 → `Delivered`. 응답의 `message_id`를 기억해.
  3. `poll_interval_secs`(기본 20초, 연결이 무거움)마다 `history(limit=30)`를 읽고 기준 seq 뒤의 이벤트를 처리해.
- 답 판정(oheasy `classify`)
  - `message.user`: 에코야. 내 `message_id`면 버리고, 그 밖의 것(앱에서 직접 보낸 글)은 `Progress("[앱에서 보낸 글] …")`로 남겨.
  - `message.assistant`이면서 `message_id == reply_to_message_id`: 뮤즈가 먼저 보낸 알림이라 답이 아니야. 작업을 보낸 뒤에 온 것만 Progress로 남겨.
  - `message.assistant`이면서 `status`가 비어 있음: 아직 쓰는 중이야. 커서를 옮기지 않고 다음 polling에서 다시 봐.
  - `message.assistant`이면서 `status`가 있음: 완결된 답이야. 모아 둬.
- 완료: 완결된 답이 있고, 열린 승인이 없고, `quiet_secs`(기본 30초) 동안 새 이벤트가 없으면 `Reply(합친 답)`. 예고성 답("만들고 있어")은 Pickle의 `still_working` 규칙을 그대로 써.
  `reply_to_message_id`가 내 `message_id`를 가리키는지는 실계정에서 확인해. 가리킨다면 짝짓기에 쓰고, 아니면 순서로 짝지어.
- 전체 상한 `max_wait_secs`(기본 30분, 영상 생성 같은 긴 작업이 있어서 설정 가능). 넘으면 `Failed("timeout")`.
- **보내기 전의 메시지(#67):** 지난번 확인 뒤부터 작업을 보내기 전까지 시작된 비서 메시지는 뮤즈가 먼저 보낸 글까지 포함해 개수만 Progress로 남기고, 내용은 저장하지 않아.
  이전 작업의 늦은 답인지 앱에서 나눈 대화인지 nunchi가 구분할 수 없어서야. 늦은 답은 Muse 앱에서 봐.
  보낼 때 뮤즈가 아직 쓰고 있던 메시지는 완결된 뒤에 세. 그래서 한 작업에 이 알림이 여러 번 남을 수 있고, 매번 새로 확인한 개수만 적어.
  뮤즈가 먼저 보낸 글의 정지 단어 검사는 그대로 해. 걸리면 경로를 끄고, 사유에는 찾은 단어만 남겨. 이때는 개수를 남기지 않아.
- **읽지 못한 구간(#32):** 이력은 최근 30개를 읽어. 저장된 커서에 닿지 않으면(가장 오래된 seq가 커서+1보다 크면) `limit=100`으로 한 번 더 읽어. `limit` 말고 이력을 앞으로 넘겨 읽는 매개변수는 확인된 게 없어.
  100개 조회가 실패하거나 더 주지 않으면 읽은 것만으로 계속해. 연결이 끊겼으면 다시 연결해. 게이트웨이가 토큰을 거절하면 첫 연결처럼 한 번 새로 받아. 다시 연결하지 못하면 작업이 실패하는데, 이미 읽은 것에 경고가 있으면 그 경고로 경로를 꺼. 계정 거절(6절)이면 평소처럼 경로를 꺼. 응답이 없거나 502/503이 이어지면 이 조회에 최대 40초가 더 걸려. 그 사이 데몬을 꺼도 이미 읽은 경고가 있으면 경로를 꺼. 커서는 그대로라서, 경로를 다시 켜면 같은 경고로 한 번 더 꺼질 수 있어.
  그래도 닿지 않으면 작업은 그대로 보내고, 위의 개수 알림에 "앞선 일부 메시지는 nunchi가 확인하지 못했을 수 있어"를 붙여 Muse 앱의 경고를 확인하라고 알려. 셀 메시지가 없으면 이 문장만 남겨. 이때 개수는 "적어도 N건"이야.
  커서는 읽은 곳까지 옮겨서 같은 구간은 한 번만 알려. 알림과 커서는 한 원장 트랜잭션으로 저장해. 둘 중 하나라도 저장하지 못하면 작업이 실패하고 다음 작업에서 다시 알려. 읽지 못한 구간 뒤에서 경고를 찾으면 알림 저장을 기다리지 않고 바로 경로를 꺼. 그때 원장이 알림을 거절하면 알림은 빠질 수 있지만, 경로는 꺼지고 사유도 남아. 두 조회에서 같은 메시지의 내용이 다르면 경고가 있는 쪽으로 판단해. 답을 기다리는 동안 생긴 구간도 같아. 작업을 멈추지 않고, 다음 작업도 막지 않아.
  seq가 하나씩 늘어난다는 근거는 없어. 번호를 건너뛴 것과 이벤트를 놓친 것을 구분할 수 없어서, 놓친 게 없어도 알림이 남을 수 있어.
  **남은 위험:** 읽지 못한 구간에 정지·경고 알림이 있으면 nunchi는 알아채지 못하고 경로도 끄지 않아. 이 알림을 보면 Muse 앱에서 직접 확인해. `limit=100`은 실계정에서 아직 써 보지 않았어.
- 파일: 답에 딸린 `sandbox://workspace/…` 주소는 답 끝에 목록으로만 적어. 내려받기(`/media/raw/workspace/…`)는 이번 범위가 아니야. 그래서 `files=false`야.
- 응답 본문은 신뢰할 수 없는 데이터야. 제어문자를 지우고 토큰을 가린 뒤 원장에 써. MCP로 내보낼 때는 기존 울타리(fence)를 거쳐.
- 최종 답을 포함해 이벤트 하나의 텍스트는 256 KiB까지야.
  작업 중 모으는 답과 파일 목록은 구분자 포함 1 MiB, 합계 1,024개까지야.
  승인이 열리거나 닫혀도 누적량은 초기화하지 않아. 이 크기나 개수를 넘으면 작업이 실패해.
- [진행 기록 한도](../plan.md#진행-기록-한도)로 비서의 글을 생략해도 커서는 읽은 곳까지 옮기고 답을 계속 기다려. 열린 승인 수와 미저장 메시지 안내는 비서의 글로 세지 않아.

## 5. 승인 카드
- Muse는 설정에 따라 쓰기 작업 전에 승인을 물어(선택지: 한 번 허용, 이 작업 동안 허용, 이 사이트 허용, 항상 허용, 거부).
  oheasy는 이 승인을 채팅이 아니라 sentinel 서비스 `GET /approvals`(응답 약 123 KB)에서 15초마다 읽어.
- 감지: `status == "pending"`이고 만료(`request_expires_at_ms`)되지 않은 항목을 `ProviderEvent::Approval`로 기록해(kind `card`, 작업 상태 `awaiting_approval`).
  key는 `approval_id`야(형식이 맞지 않으면 Pickle처럼 `h-` 해시). 질문은 `permission_question.text`·`action_description`·`short_explanation`을 합치고, 선택지는 `decision_options`의 `label_text`를 써.
  정리한 뒤 빈 선택지는 빼고, 남은 선택지가 16개를 넘으면 작업이 실패해.
  목록에서 사라지거나 pending이 아니게 되면 `ApprovalResolved`를 남기고, 만료되면 expired로 남겨.
- **응답은 만들지 않아.** `POST /approvals/{id}/decide`는 구현하지 않아. 사람이 Muse 앱이나 웹에서 직접 답해.
  (AGENTS.md 보안 규칙. CLI 응답은 P7 승인함과 같이 설계하고, MCP에는 앞으로도 목록 조회만 둬.)
- 승인이 걸린 작업이 꼭 nunchi 작업이라는 보장은 없어. 앱에서 시킨 일일 수도 있어. 그래서 이렇게 기록해.
  - 작업이 진행 중일 때 새로 생긴 승인은 그 작업의 승인으로 기록해.
  - 실계정으로 8절을 확인할 때까지 기존의 ‘열린 승인이 있어도 전송’ 규칙을 대체해.
    보내기 전에 만료되지 않은 pending 승인이 있으면 그 작업에 승인 카드를 기록하고, 전송 없이 `pending approval: answer it in the Muse app`으로 실패해.
    작업이 끝나면 원장에서는 `closed`로 바뀌어 `nunchi approvals --all`에서 상태를 볼 수 있어(내용은 나오지 않아). Muse 앱에서는 직접 답해야 해.
- 승인이 열려 있는 동안은 `max_wait`을 세지 않고, 승인 TTL(`card_ttl_secs`, 기본 6시간)이 지나면 실패로 끝내(Pickle과 같음).

## 6. 실패 신호와 kill switch
oheasy가 분류하는 오류는 `login_required`(401), `forbidden`(403), `unauthorized`·`refused`(게이트웨이 거절), `pin_mismatch`, `vm_unavailable`, `tls_cert` 등이야.
**계정 정지를 뜻하는 실제 코드는 아직 아무도 확인하지 못했어.** 그래서 Pickle처럼 허용 목록 + fail-closed로 분류해.

| 신호 | 분류 | 동작 |
|---|---|---|
| 본문(키·값, 중첩 포함)에 `suspend|banned|block|restrict|captcha|warning|locked|disabled|terminated|strike|violation`이나 한국어 `정지|제한|차단|경고`가 있는 거절 응답 | 정지 신호 | `Blocked`로 경로를 끄고 진행 중 작업을 실패 처리. 재시도하지 않아 |
| 채팅에 뮤즈가 먼저 보낸 알림(push)에 위 단어가 있음 | 정지 신호 | 위와 같아. 알림은 답으로 기록하지 않아 |
| `401 {"type":"hatchAdmissionInvalidated","reason":"session"}`, 쿠키에 `hatch_sess` 없음 | 인증 필요(허용 목록) | 작업 실패 + `nunchi login muse` 안내. 경로는 켜 둬 |
| 게이트웨이 `unauthorized`·`refused` | 토큰 낡음(허용 목록) | hatch 토큰을 한 번 다시 받아 재시도. 또 실패하면 인증 필요로 처리 |
| `vm_unavailable`, 502/503/504 | 일시 장애(허용 목록) | 3절의 연결·GET 조건에서만 재시도. POST는 재전송하지 않아 |
| 403인데 본문이 없거나 단어가 없음 | **정지 신호(fail-closed)** | 경로를 꺼. 사람이 확인해 보고 헤더나 UA 불일치였으면 `route enable` |
| 401·403·423·429·451 중 위 목록에 없는 것, 인증 2xx 본문이 1 MiB를 넘거나 끝까지 읽었는데 JSON이 아닌 경우 | 정지 신호(fail-closed) | 경로를 꺼 |
| 인증 2xx 본문을 읽다가 연결이 끊김 | `network` | 작업만 실패하고 경로는 켜 둬 |
| `tls_cert`, `strict_pin`에서 `pin_mismatch` | 보안 이상 | 경로를 끄고 사람이 확인 |
| CAPTCHA나 추가 인증 요구(체크포인트 페이지) | 로그인 차단 | 경로를 끄고 사람이 확인 |
| 와이어 형식 깨짐(protobuf 해석 실패, `chat_events` 없음) | 프로토콜 깨짐 | 작업 실패. 1일 안에 복구하지 못하면 사람이 전환 결정(`docs/plan.md` 규칙 3) |

- 로그인 차단은 범용 `disable_route` IPC로 데몬에 알려. 데몬은 작업 차단과 같은 원장 연결을 써.
  데몬이 없을 때만 CLI가 `daemon.lock`을 잡고 기록해. 어느 쪽이든 원장에 쓰지 못하면 표식 파일에 써(`pickle.md` 5절). 표식 파일도 쓰지 못하면 데몬은 메모리에서만 막아서 재시작하면 사라질 수 있고, CLI는 `block was not recorded` 오류로 끝나. `disable_route`는 차단만 할 수 있어.
  다시 켜려면 데몬 실행 중에 사람이 `nunchi route enable muse`로 사유를 확인하고 TTY에서 `yes`를 입력해.
- JSON 키의 값이 false, null, 0, 빈 문자열·배열·객체면 그 키만으로 차단하지 않아. 문자열 값의 정지 단어는 검사해.
- 403을 fail-closed로 두면 UA나 헤더 불일치 같은 오탐이 있을 수 있어. 그래도 놓치면 계정이 위험하니 끄는 쪽을 택해.
  실계정 검증에서 실제 정지·경고 응답을 보면 이 표를 고쳐.

## 7. transport와 capability
```toml
[agents.muse]
transport = "private"
# 선택: user_agent, poll_interval_secs(20), quiet_secs(30), max_wait_secs(1800),
#       card_ttl_secs(21600), approvals_interval_secs(15), strict_pin(false)
# base_url·gateway_url은 테스트 전용이야. http/ws 루프백만 받아. 모르는 키는 시작 오류야.
```
- Muse capabilities(private): `delivery=Poll`, `transport=Private`, `wakeable=true`(보내면 VM을 깨워 바로 시작해), `files=false`, `approvals=true`.
- 설정에 `[agents.muse]`가 있을 때만 등록해(Pickle과 같음).
- 비서 이름으로 분기하는 코드를 core, cli, mcp에 넣지 않아. `nunchi login muse`는 기존 `nunchi_providers::login` 디스패치로 처리해.

## 8. 검증
- 단위·통합 테스트: 루프백 가짜 HTTP 서버와 가짜 게이트웨이(평문 ws, Noise XX 응답자, 키 고정)로 확인해.
  - 인증 체인과 헤더 묶음, 401·403·`vm_unavailable` 분류
  - Noise 핸드셰이크, 핀 새로 저장·일치·회전·strict
  - 조각 재조립과 상한(순서가 뒤바뀐 조각, 상한 초과)
  - 기준 seq 실패 시 보내지 않기, 에코 거르기, 쓰는 중인 답 다시 보기, 완료 판정
  - 승인 감지·해제·만료, 정지 단어와 fail-closed 403이 경로를 한 번만 끄는지
  - 루프백 세션이 운영 Keychain 항목에 닿지 않는지
- 음성 경로: TLS 인증서 오류가 반드시 실패하는지(자체 서명 서버), 오류와 로그에 토큰·쿠키·접속 URL이 없는지.
- 실계정 검증(완료 조건): 사용자가 `nunchi login muse`로 쿠키를 넣고 `nunchi ask --wait muse "…"` → 원장에 답이 기록되는지 확인해.
  MCP `send_task` → `get_result`도 한 번 돌려 봐. 그때 함께 확인할 것: 정지나 경고 응답의 실제 모양,
  `reply_to_message_id` 짝짓기, hatch 토큰 실제 수명, VM 깨우기(`/api/hatch/vm/wake`) 응답 형식과 본문 구조, 승인 목록의 모양.
  승인을 확인할 때는 부작용이 없는 작업만 써. 열린 승인이 있는 동안 일반 채팅을 승인 응답으로 해석하지 않는지 실계정에서 확인해.
- **실계정 송수신 확인(2026-12-22, `bb62715`):** 운영 홈에서 사용자가 `nunchi login muse`로 쿠키를 넣었어.
  `nunchi ask --wait muse`가 약 65초 만에 completed, 답 `확인`을 받았고, OMO MCP `send_task` → `get_result`도 약 63초 만에 completed였어.
  원장에는 두 작업 모두 submitted → delivered → reply가 남았고, 경로는 계속 enabled였어. 증거는 `.omo/evidence/p3-muse-live.txt`야.
- **재확인(2026-12-22, `f83e8f6`):** CodeAnt 반영으로 응답 분류가 엄격해진 뒤 `nunchi ask --wait muse`를 1회 다시 돌려 약 69초 만에 completed, 답 `확인`을 받았어.
  VM이 깨어나며 서버 키가 바뀌어 회전 Progress(옛·새 지문 16자)가 한 번 남았고, 뮤즈가 먼저 보낸 글은 Progress로 기록돼 이번 답과 섞이지 않았어(그때는 내용까지 저장했고, #67부터는 개수만 남겨).
  같은 문장을 CLI·MCP로 두 번 보낸 1차 검증에서 뮤즈가 두 번 실행했어. 지금은 맡길 때 `idempotency_key`를 쓰면 다시 맡겨도 작업이 하나야(#34, README).
  아직 확인하지 못한 것: 정지·경고 응답의 실제 모양, `reply_to_message_id` 짝짓기, hatch 토큰 실제 수명, wake 응답 모양, 승인 목록 모양,
  열린 승인 중 채팅 해석. 이 항목들이 확인되기 전까지 6절의 fail-closed 분류와 5절의 "열린 승인이 있으면 보내지 않음" 규칙을 유지해.

## 9. 대체 경로 (이번 범위 아님)
- **공식: 커스텀 커넥터(MCP).** Muse는 사용자가 커스텀 커넥터를 붙일 수 있어(Meta 도움말 "How Muse works with Connectors").
  nunchi MCP를 원격 HTTPS(Funnel)로 열면 Muse가 그 도구를 호출할 수 있어. 다만 nunchi가 Muse를 깨울 수 없는 inbound 경로야.
  Muse 예약 작업이 일을 가져가는 Pickle inbox와 같은 모양이 될 가능성이 커.
  공개 등록이 아니라 개인용 커스텀 커넥터라면 Connector Terms(https://platform.muse.ai/terms)의 제출·심사 의무가 적용되는지 확인해야 해.
  정지 신호가 오거나 사용자가 결정하면 이 경로를 `transport = "official"`로 설계해.
- **Slack:** P6에서 Muse의 Slack 응답 여부를 사전 검증해.

## 10. 작업 나누기(워커)
1. 프로토콜 층: `noise`·`wire`·`gateway`와 가짜 게이트웨이 테스트 도구. core 변경 없음.
2. 어댑터 층: `auth`·`session`(Keychain)·`chat`·`approvals`·`mod`, 설정 키, `nunchi login/logout muse`, `THIRD_PARTY_NOTICES.md`.
3. 코디네이터: 게이트 리뷰. 인증·시크릿·외부 통신이 걸려서 민감 리뷰를 fable과 astra에 따로 받아. 실계정 검증은 사용자와 같이 하고, 그다음 PR 흐름을 진행해.

## 구현 메모: 설계와 다른 점
- 쿠키는 무반향 TTY에서만 받아. `--cookie-stdin`은 없어. 로그인 옵션 도움말은 `nunchi login muse -- --help`로 봐.
- 운영 토큰이 테스트 게이트웨이로 가지 않도록 `base_url`과 `gateway_url`은 루프백 주소를 짝으로만 받아.
- VM ID가 없으면 깨울 대상을 모르므로 `/api/session`을 3초 간격으로 최대 40초 동안 다시 조회해.
- `login`·`rpc`·`refusal`·`turn`을 따로 나눴어. 승인 목록은 전송 전과 완료 직전에도 확인해.
- 발급 후 연결과 전송 직전에 저장 세션을 다시 확인해. 작업 중 교체 전후의 인증값을 모두 가리고, VM이 바뀌면 작업을 중단해.
  커서는 `cursor:sha256:<VM ID의 SHA-256 소문자 hex>`별로 유지해. 새 키가 없으면 기존 `pin:<vm_id>`·`cursor:<vm_id>`를 읽어 옮겨.
  VM을 알 수 없는 옛 `cursor`는 가져오지 않고 첫 조회 기준점에서 시작해. 경고 알림은 경로 차단을 원장에 기록한 뒤에만 커서를 옮겨.
- 첫 조회 응답에 정지·경고 알림이 있어도 저장된 커서 뒤의 이력을 마저 읽고, 가장 오래된 알림부터 경로를 꺼(#32). 커서는 그 알림까지만 옮겨서, 경로를 다시 켜면 그 뒤의 알림을 이어서 검사해. 그래서 알림이 여러 개면 여러 번 꺼질 수 있어.
  마저 읽지 못하면 첫 조회의 알림으로 경로를 끄고 커서는 그대로 둬. 다시 켜면 같은 구간을 처음부터 검사해.
- 루프백 테스트에 더해 2026-12-22 실계정 송수신(CLI·MCP)을 확인했어(8절). 8절의 미확인 항목은 남아 있어.
