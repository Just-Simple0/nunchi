# nunchi 개발 계획

작성: 2026-12-19 · 근거: 레퍼런스 조사(아래 "근거" 절)

## 방향
- nunchi는 이미 있는 AI 비서들에게 일을 맡기고 결과를 회수하는 허브야. 비서를 직접 만들지 않아.
- 1차 사용자는 OMO·Claude Code·Codex 같은 에이전트(MCP 경유)와 나(CLI)야. 대시보드는 그다음이야.
- **전송 경로 우선순위 (결정, 2026-12-19):**
  1. 비공개 API: Pickle, Muse (oheasy가 증명한 방식)
  2. 막히면 Slack: 각 비서의 공식 Slack 연동을 통해 메시지를 보내고 받아
  3. 공식 MCP: Dots(MCP Events), Duet(원격 커넥터). 비공개 경로가 없으니 처음부터 이 경로야
- 비서 하나는 전송 경로(transport) 여러 개를 가질 수 있어. 경로를 바꾸는 건 설정 변경으로 끝나야 하고, core·CLI·MCP 코드는 건드리지 않아.

## Slack 전환 규칙
비서별로 아래 중 하나가 생기면 그 비서의 비공개 경로를 **즉시 끄고** Slack 경로로 바꿔.
1. 계정 정지나 경고 신호. 예: Pickle `403 account_suspended`, 경고 메일, 기능 제한
2. 로그인 차단. 예: CAPTCHA, 기기 바인딩, 정책 변경으로 세션을 만들 수 없음
3. 프로토콜이 깨졌는데 1일 안에 복구하지 못함

정지 신호가 감지되면 데몬은 그 경로를 자동으로 끄고(kill switch), 다시 켜기 전에 사람이 확인해야 해.
Pickle(약관 제8조)은 약관상 비공개 접근을 금지해. 위험은 본인 계정으로 감수해.

## 단계

| 단계 | 내용 | 완료 기준 | 예상 |
|---|---|---|---|
| P0 기반 | Cargo 워크스페이스, 데몬 골격, SQLite 원장(rusqlite+FTS5), Unix 소켓 IPC, CLI 골격, Provider trait과 transport·capability (Keychain 저장은 P1으로 이동) | `cargo build`·`cargo test` 통과, 명령을 AGENTS.md에 기록, 가짜(mock) 프로바이더로 `nunchi ask/wait/history` 왕복 | 2~3일 |
| P1 Pickle (비공개) | 로그인(Kakao/전화번호), Keychain 저장, 전송, 응답 polling(15초 무응답이면 완료), 승인 카드, 정지 신호 kill switch | 실제 계정으로 송수신 1회 이상 성공, 원장에 기록. **2026-12-19 로그인 차단:** 새 로그인에 `app_proof_required`가 와서 전환 규칙 2를 적용했어. P1은 열린 채로 둬 | 2~3일 |
| P2 MCP 서버 | rmcp stdio: `list_agents`, `send_task`, `get_status`, `get_result`, `get_history`, `list_approvals`. OMO에 등록 | **1차 마일스톤:** OMO에서 자연어로 피클에게 일을 맡기고 결과를 받음 | 1~2일 |
| P2b Pickle inbox (공식 기능, inbound) | Pickle은 MCP 서버를 등록할 수 없어(2026-12-20 확인). 대신 nunchi가 REST inbox를 Tailscale Funnel로 열고, Pickle 예약 작업(`check.sh`, 최소 5분)이 셸에서 작업을 가져가고 답을 제출해. nunchi가 Pickle을 깨울 수 없어. 설계: `docs/providers/pickle-inbox.md`. **완료(2026-12-21)**: 실계정 왕복 확인 | OMO가 맡긴 일을 Pickle이 inbox에서 가져가 처리하고, 그 답이 원장에 기록됨 | 2~3일 |
| P3 Muse (비공개) | oheasy의 muse 구현을 참고한 어댑터. 설계: `docs/providers/muse.md`. **완료(2026-12-22)**: CLI·MCP 실계정 왕복 확인 | 실제 계정으로 송수신 성공 | 2~3일 |
| P4 Dots (공식) | dots-bridge 사이드카, 터널, OAuth, MCP Events 구독. 설계: `docs/providers/dots.md`. **완료(2026-12-22)**: CLI·MCP 실계정 왕복 확인 | dot에게 맡긴 작업의 진행 상황과 최종 답이 원장에 도착 | 2~4일 |
| P5 Duet (공식, inbound) | 원격 MCP 커넥터. nunchi inbox를 Tailscale Funnel의 `/duet`으로 직접 열어(Cloudflare Worker는 쓰지 않아). 전송 완료와 응답 도착을 별도 상태로 둠. 설계: `docs/providers/duet.md`. **완료(2026-12-24)**: OMO MCP 실계정 왕복 확인 | 메시지를 남기고, Duet이 읽어간 뒤 답을 회수 | 2~3일 |
| P6 Slack 경로 | Slack 봇 transport: 비서에게 멘션이나 DM을 보내고 답장을 회수 | 전환 규칙이 발동된 비서가 Slack 경로로 송수신 성공 | 2~3일 |
| P7 대시보드 | Axum + htmx: 비서별·통합 채팅방, 작업 목록, 승인함, 검색 | 브라우저에서 주요 흐름 동작 | 3~5일 |
| P8 보안·통합·배포 | 시크릿 점검, 장애 격리 테스트, LaunchAgent 설치, 서명 빌드의 Keychain 동작 확인 | 배포 체크리스트 통과 | 2~3일 |

- P0~P2 (약 5~8일)가 1차 목표야. 전체는 약 18~29일.
- **Pickle 경로 변경 (2026-12-19):** Pickle 백엔드가 SMS·Kakao 로그인에 `401 app_proof_required`를 돌려줘서 비공개 경로로는 새 세션을 만들 수 없어.
  전환 규칙 2(로그인 차단)를 적용했어. app proof를 우회하는 시도는 하지 않아. 대체 경로는 P2 다음의 P2b Pickle inbox야.
  그래서 P2 1차 마일스톤의 "피클에게 일을 맡김"은 P2b가 끝나야 달성돼.
- **추후: Grok Bot.** 검증할 계정이 없어서 MVP에서 뺐어. 계정이 생기면 비공개 경로(oheasy `grok_cli.rs` 참고)나
  커스텀 MCP 커넥터로 추가해. xAI AUP는 비인가 자동 접근을 금지해.
- **Slack 사전 검증 (각 비서의 비공개·공식 경로 개발이 끝난 뒤, 비서당 0.5일):** 두 가지를 확인해. 비서별로 Slack에서 불렀을 때 답하는지(2026-12-24에 네 비서 모두 답하는 걸 확인했어. `docs/providers/slack.md`), 그리고 봇이 보낸 메시지에도 반응하는지. 대체 경로가 실제로 쓸 수 있는지 미리 알아두려는 거야.

## 비서끼리 부탁하기와 이후 버전 계획
| 버전 | 내용 |
|---|---|
| 0.3.0 | 공개했어. Pickle과 Duet이 남긴 부탁을 사용자가 대시보드에서 전달해 |
| 0.3.1 | 버그를 고치고, `nunchi web`을 실행하면 대시보드가 브라우저에서 바로 열리고, 터미널 출력을 읽기 쉽게 해. 원장 스키마는 0.3.0과 같아(8) |
| 0.3.2 | 태그만 달고 공개하지 않았어. 수정은 모두 0.3.3에 들어 있어 |
| 0.3.3 | 전체를 보안 점검하고 찾은 문제와 그 원인을 고쳐(#124, #151). 원장 스키마는 8 그대로야 |
| 0.4.0 | 대시보드를 새로 디자인하고 부탁하기를 더 쉽게 만들어. Dots도 부탁을 남길 수 있게 해. Muse는 #122 연결 시험을 통과한 뒤에만 더해(#118, #122, #109, #126, #121) |
| 0.5.0 | 부탁을 Slack에 표시해(#56, #123) |
| 0.5.1 | 전체 보안 점검(#125) |

## 작업 모델 (A2A 참고, 자체 정의)
- 작업 상태: `submitted` → `working` → `input_required` / `auth_required` / `awaiting_approval` → `completed` / `failed` / `canceled` / `rejected`
- 승인(`awaiting_approval`)은 사람이 확인해야 하는 민감 행위(결제·발송·통화·인증코드)야. A2A의 입력 대기와는 다른 상태로 둬. MCP에는 승인 응답 도구를 두지 않아.
- 전송(`delivered`)과 응답(`responded`)은 따로 기록해. Duet처럼 응답 시점을 보장할 수 없는 비서가 있기 때문이야.
- 프로바이더 capability: `delivery`(sync/poll/push/inbound), `wakeable`, `files`, `approvals`, `transport_kind`(private/slack/official)

### 진행 기록 한도

원장은 작업 하나에 비서가 보낸 진행 글을 최대 2,048건, 본문 합계 UTF-8 8 MiB까지 저장해. 다시 수령하거나 승인을 기다려도 이어서 세.
한도를 넘긴 글만 생략해. 작업 상태와 갱신 시각, 비서가 읽은 위치는 그대로 갱신하고 최종 답도 자동으로 넘겨.
메일함은 예외야. 진행 답변을 거절하고 안내를 남기거나 리스를 연장하지 않아.

최종 답, 실패, 승인 요청·해제와 nunchi가 직접 쓴 안내는 진행 글 한도 때문에 생략하지 않아.
앞 작업 대기, 미저장 메시지 수, 키 회전, 작업당 한 번 남기는 생략 안내도 이력에는 `progress`로 보여서 한도보다 더 많을 수 있어.
비공개 Muse와 Pickle은 승인 요청·해제와 어댑터 자체 안내를 별도로 합산해. 한 작업에서 2,048건이나 8 MiB를 넘기면 해당 기록을 건너뛰고 계속하는 대신 작업을 실패로 끝내.

## 기술 스택
`tokio` · `axum` · `reqwest` · `rmcp`(공식 MCP SDK) · `rusqlite`(bundled, FTS5) · `keyring` · `tracing`
- IPC: Unix 도메인 소켓 + 버전 붙은 JSON
- HTTP(대시보드, MCP Streamable HTTP): loopback에만 바인딩
- 상주 실행: `~/Library/LaunchAgents`
- 어댑터 격리: 기본은 같은 프로세스 안의 trait. Python 사이드카(dots-bridge)는 별도 프로세스

## 코드 출처 정책
- 포크하지 않아. 저장소 구조와 core는 처음부터 직접 짜.
- oheasy(MIT, Rust)의 프로바이더 프로토콜 코드는 참고하거나 옮겨올 수 있어. 옮길 때는 파일 머리에 원본 경로와 MIT 저작권 고지를 남기고, `THIRD_PARTY_NOTICES.md`에 기록해.
- dots-bridge, claude-duet-bridge(둘 다 MIT)도 같은 규칙을 따라. AGPL 코드(mautrix-telegram 등)는 옮기지 않아.

## 근거
- 비서·약관: oheasy protocol.md, OpenAI dots·MCP Events 문서, Claude Duet 발표, Pickle 약관 제4·5·8·12조, Muse Supplemental/Connector Terms, xAI AUP·Grok Bot Terms
- 구조: A2A v1.0, MCP 2026-07-28, mautrix bridgev2, mcp-proxy
- 스택: rmcp 3.13, rusqlite 0.44, keyring 4.2, deagle·Tower(구조 참고)
