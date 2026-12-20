# Pickle inbox 설계 (P2b)

상태: 설계 확인됨(2026-12-20, lease 연장·별도 하위 명령·토큰 명령 결정) · 작성 2026-12-20

## 0. 왜 바꿨나
- 원래 P2b는 "Pickle 공식 원격 MCP 커넥터"였어. 공식 도움말(`pickle.com/help`의 연결과 금고 5개 글, "피클은 어떤 앱인가요?")에는
  MCP나 사용자 지정 서버 주소 이야기가 없어. 목록에 없는 서비스는 피클에게 채팅으로 요청하는 것뿐이야.
- 2026-12-20에 사용자가 피클 앱에서 직접 물어본 답(비서 응답이라 신뢰할 수 없는 정보, 스파이크로 확인 필요):
  - MCP 서버를 등록해서 도구를 붙이는 건 안 돼.
  - 피클 셸에서 공인 HTTPS(443) 주소로 `curl`이나 `python3`로 JSON을 보낼 수 있어. 사설 IP와 localhost는 막혀.
  - 금고(볼트)에 Named Secret(예: `HUB_API_TOKEN`)으로 저장하면 셸 환경 변수로 들어와. 출력에 값이 나와도 `[secret]`으로 가려져.
    사이트(`--site`)로 범위를 좁히면 셸에 전달되지 않아서 범위 제한 없이 저장해야 해.
  - 예약 작업에 사전 조건 스크립트 `check.sh`를 붙이면 최소 5분 주기야. `exit 0`이면 피클을 깨우고 `exit 1`이면 넘겨.
    없으면 최소 30분이야. `check.sh`는 `python3` 표준 라이브러리만 쓰고, 실행 60초, stdout 16,384바이트까지야.
    `check.sh` 안에도 금고 환경 변수가 들어오는지는 피클도 확실하지 않대. → 2026-12-20 스파이크로 들어오는 것을 확인했어(7절).
  - 피클을 깨울 때마다 일일 사용량 한도를 써. 한도를 다 쓰면 새벽 4시 초기화 전까지 예약 작업을 건너뛰어.
- 그래서 P2b는 **REST inbox**로 해. nunchi가 작은 HTTPS API를 열고, 피클이 주기적으로 와서 일을 가져가고 답을 제출해.
  피클의 공식 기능(셸, 금고, 예약 작업)만 쓰니까 비공개 API(약관 제8조) 위험은 없어.

## 1. 구조
```
OMO ─(stdio MCP: send_task)─▶ nunchi daemon ──원장(submitted)
                                   ▲
피클 예약 작업 check.sh ─(HTTPS 443, Bearer)─▶ Tailscale Funnel ─▶ 127.0.0.1:<port> nunchi inbox HTTP
피클 셸(깨어난 뒤) ── GET inbox / claim / reply ──┘
```
- **inbox HTTP 서버:** axum(이미 의존성에 있어). `127.0.0.1`에만 바인딩해. 데몬 IPC에 붙어 원장을 읽고 써.
  데몬과 별도인 하위 명령 `nunchi inbox serve`로 띄워(2026-12-20 결정).
  그래야 HTTP 장애가 데몬과 다른 프로바이더를 멈추지 않아(장애 격리).
- **공개:** Tailscale Funnel. `tailscale funnel --bg 127.0.0.1:<port>`로 고정 주소 `https://<기기>.<tailnet>.ts.net`(443)을 써.
  Funnel 공개 포트는 443·8443·10000만 돼. 리버스 프록시 대상은 `http://127.0.0.1`만 지원해. TLS 인증서는 Tailscale이 자동 발급해.
  Funnel은 아직 베타야. nunchi는 Funnel을 직접 켜고 끄지 않아. 사람이 켜고, `nunchi`는 문서로만 안내해.
- **Host 검사:** 허용 Host는 루프백과 설정의 공개 호스트(`public_host`)만이야. 나머지는 거절해(DNS rebinding 대비).

## 2. 어댑터와 capability
- 범용 `inbox` 어댑터를 `crates/providers`에 둬. 비서 이름으로 분기하지 않아. P5 Duet도 같은 어댑터를 다시 써.
- capability: `delivery=inbound`, `wakeable=false`, `transport_kind=official`, `files=false`, `approvals=false`.
- 설정:
  ```toml
  [agents.pickle]
  transport = "official"
  public_host = "<기기>.<tailnet>.ts.net"   # 허용 Host
  # 선택: listen_port, lease_secs(600), expire_secs(86400), max_reply_bytes(65536)
  ```
  기존 `transport = "private"` 경로는 그대로 남아. 경로 전환은 설정 변경으로 끝나.
- 지연을 숨기지 않아. `list_agents`와 `send_task` 응답에 "피클이 확인할 때까지(최소 5분 주기, 일일 한도 소진 시 새벽 4시 이후) 대기"를 적어.

## 3. 작업 수명주기
| 원장 상태 | 언제 |
|---|---|
| `submitted` | OMO가 `send_task`로 맡김. inbox에 보여 |
| `delivered` | 피클이 `claim`. lease 시작 |
| `submitted`로 복귀 | lease 만료(기본 600초) 안에 `reply`가 없음. 다시 가져갈 수 있어. `final=false` 중간 reply는 lease를 `lease_secs`만큼 다시 늘려 |
| `responded` / `completed` | `reply`. `final=false`면 중간 답, `final=true`면 완료 |
| `expired`(실패로 기록) | `expire_secs` 안에 아무도 가져가지 않음 |
- `input_required`·`awaiting_approval`은 이 경로에서 만들지 않아. 피클 쪽 승인은 피클 앱의 승인 카드에서 끝나.

## 4. API
모든 요청은 `Authorization: Bearer <token>`이 필요해. 토큰이 정한 비서(pickle)의 작업만 보여.
| 메서드·경로 | 용도 | 응답 |
|---|---|---|
| `GET /v1/inbox/count` | `check.sh` 전용. 가져갈 작업 수 | `{"count": n}` |
| `GET /v1/inbox` | 대기 작업 요약. 항목 본문은 잘라서 전체를 16KB 아래로 | `{"tasks":[{id, created_at, preview}]}` |
| `GET /v1/tasks/{id}` | 작업 본문 전체 | `{id, text, state}` |
| `POST /v1/tasks/{id}/claim` | 가져가기. 이미 다른 lease가 살아 있으면 409 | `{lease_expires_at}` |
| `POST /v1/tasks/{id}/reply` | `{text, final, idempotency_key}`. 같은 키로 다시 보내면 같은 결과 | `{state}` |
- 다른 비서의 작업, 기록 검색, 승인 목록·응답은 노출하지 않아. 승인 응답 API는 만들지 않아(보안 규칙).
- 요청 본문 상한(`max_reply_bytes`)과 토큰별 속도 제한을 둬. 초과는 413·429야.
- 피클이 보낸 텍스트는 신뢰할 수 없는 데이터로 저장해. OMO로 나갈 때는 기존 nonce 울타리(`fence.rs`)로 감싸.
- 작업 본문 머리에 "nunchi를 거쳐 다른 에이전트가 맡긴 일" 표시와, 결제·발송·통화는 피클 승인 카드로 사람에게 확인받으라는 안내를 붙여.
  피클이 전화와 결제를 할 수 있어서, 위임된 텍스트가 곧 피클에게 가는 지시가 되기 때문이야.

## 5. 토큰
- `nunchi inbox token pickle`: 토큰이 없으면 새로 만들어 Keychain(service `nunchi`, account `inbox-pickle`)에 저장하고 한 번만 출력해.
  이미 있으면 덮어쓰지 않고 오류로 끝내며 `--rotate`를 안내해.
- `nunchi inbox token pickle --rotate`: 새 토큰으로 바꿔 저장하고 한 번만 출력해. 이전 토큰은 바로 무효야.
- 원장·로그에는 토큰도 해시도 남기지 않아.
- 피클 금고에는 사이트 제한 없이 저장해야 해. 피클 대화 맥락에서는 가려지지만, 스크립트가 값을 밖으로 보내는 건 막지 못해.
  그래서 토큰 권한을 이 비서의 inbox로만 좁히고, 의심되면 바로 회전해.
- **금고에 넣는 경로(2단계에서 정식화):** 스파이크 때 피클 앱의 보안 입력 카드에 43자 토큰이 들어가지 않았어.
  그래서 일회용 URL로 넘겼어. 난수 경로에, `X-Nunchi-Bootstrap: 1` 헤더가 있는 첫 요청 한 번만 토큰을 내주고 끝내(10분 뒤 자동 종료).
  헤더를 요구하는 건 채팅 링크 미리보기가 먼저 가져가지 못하게 하려는 거야. 피클은 셸에서 `curl … | vault add-secret HUB_API_TOKEN`으로 저장해.
  2단계에서 이 흐름을 `nunchi inbox token` 쪽 기능으로 옮길지 정해.
- 회전하면 금고 값도 다시 넣어야 해. 값이 맞는지는 양쪽 SHA-256 앞 8자리를 비교해서 확인해. 토큰 자체는 출력하지 않아.

## 6. check.sh 템플릿 (문서로 제공)
`check.sh`는 `sh`로 실행돼(스파이크에서 확인). 그래서 python3를 here-doc으로 감싸.
```sh
#!/bin/sh
# 할 일이 있으면 exit 0(피클을 깨움), 없거나 오류면 exit 1
exec python3 - <<'EOF'
import json, os, sys, urllib.request
req = urllib.request.Request("https://<기기>.<tailnet>.ts.net/v1/inbox/count",
                             headers={"Authorization": "Bearer " + os.environ["HUB_API_TOKEN"]})
try:
    with urllib.request.urlopen(req, timeout=20) as r:
        n = json.load(r)["count"]
except Exception as e:
    print(f"nunchi inbox unreachable: {type(e).__name__}"); sys.exit(1)
print(f"nunchi inbox: {n} task(s)"); sys.exit(0 if n > 0 else 1)
EOF
```
예약 작업 지시문 예: "nunchi inbox에서 작업을 하나씩 claim해서 처리하고 reply로 결과를 보내. 결제·발송·통화는 승인 카드로 나한테 확인받아."

## 7. 단계와 완료 기준
1. **스파이크:** 2절의 설정 대신 `nunchi inbox serve <agent> --port <port> --public-host <host>`로 띄워.
   먼저 5절의 토큰을 발급해. `GET /v1/ping`과 `GET /v1/inbox/count` 모두 인증이 필요해(실패 401).
   Host는 `127.0.0.1`·`localhost`·`[::1]`(포트 선택) 또는 지정한 공개 호스트(`:443` 선택)만 허용해. 나머지는 421이야.
   count는 해당 비서의 `submitted` 건수만 세고 데몬에 연결할 수 없으면 503을 돌려줘.
   사람이 Funnel로 열고, 피클이 (a) 일반 셸에서 ping을,
   (b) `check.sh`를 붙인 5분 예약 작업에서 count를 호출해. 서버 로그로 두 호출이 모두 토큰 인증을 통과했는지 봐.
   (b)가 실패하면(금고 값이 `check.sh`에 안 들어옴) 30분 주기의 깨우기 방식으로 바꾸고 이 문서를 고쳐.
   **결과(2026-12-20): 통과.** (a) 피클 셸에서 ping 200을 받았고, (b) 5분 예약 작업의 `check.sh`가 보낸 count 호출이
   서버 로그에 06:24:56Z부터 정확히 5분 간격으로 `status=200 auth=true`로 찍혔어. 5분 주기 방식을 유지해.
   Funnel을 연 지 몇 분 만에 모르는 경로로 인증 없는 요청이 들어와 401로 거절됐어. 인터넷 스캐너로 보이고,
   공개 호스트 이름은 금방 알려진다고 가정해야 해. 그래서 2단계의 속도 제한(429)은 공개 노출 전에 꼭 넣어.
2. **inbox 구현:** 어댑터, 원장 상태, API, 토큰 명령, 테스트(lease 만료, 멱등 reply, 교차 비서 차단, Host 거절, 크기·속도 제한).
3. **실계정 검증:** OMO `send_task` → 피클 처리 → `get_result`로 답을 받아. 이걸 확인했을 때만 연동 완료로 표시해.
- 인증과 외부 노출을 건드리니까 민감 리뷰(fable·astra) 대상이야.
