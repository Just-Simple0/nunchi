# nunchi — 프로젝트 지식 베이스

Mode: solo

**Generated:** 2026-12-19
**Commit:** ed54ad9 (P0 기반)
**Branch:** feat/p0-foundation

## OVERVIEW
nunchi는 이미 있는 AI 비서(Pickle, Muse, OpenAI Dots, Claude Duet. Grok Bot은 추후)를
하나의 CLI / MCP 서버 / 웹 대시보드로 관리하고 작업을 맡기는 허브야.
AI 비서를 직접 만들지 않아. Rust 중심, macOS 우선.
포크 없이 처음부터 만들어. 단계와 전송 경로 우선순위는 `docs/plan.md`를 따라.

## 현재 상태
- P0 기반을 구현했어. 데몬과 CLI를 띄워 내장 `echo`로 작업 완료와 한국어 기록 검색을 확인했어.
- 실제 비서 연동과 Keychain 저장은 P1부터야. 새 명령은 직접 확인한 뒤 아래 COMMANDS에 적어.
- Pickle 비공개 경로는 2026-12-19부터 로그인이 막혔어(`app_proof_required`). 대체 경로는 P2 다음의 원격 MCP 커넥터야.
- 작업 상태: `TASK_STATE.md` 인덱스와 관련 항목, 그 항목의 증거 링크만 읽어.
  `.local-work/archive/`는 요청이 있을 때만 열어.

## Sources of truth
- `docs/plan.md` — 방향, 전송 경로 우선순위, Slack 전환 규칙, 단계, 코드 출처 정책
- `PROJECT_CONTEXT.md` — 목적, 아키텍처, 외부 시스템, 용어
- `TASK_STATE.md` — 진행 중인 작업과 다음 행동
- 참고 레포(모두 MIT; 옮긴 코드는 출처와 고지를 남기고 `THIRD_PARTY_NOTICES.md`에 기록):
  - https://github.com/fivetaku/oheasy — Pickle·Muse·Grok Bot 프로토콜, 원장(ledger), 승인 카드 UX
  - https://github.com/uezo/dots-bridge — Dots MCP Events 브리지(Python)
  - https://github.com/calebgrimes/claude-duet-bridge — Duet 원격 MCP 커넥터(Cloudflare Worker)

## 목표 구조 (현재와 예정)
```
nunchi/
├── crates/core/       # SQLite 원장, Hub, Provider trait, Unix 소켓 IPC
├── crates/providers/  # 내장 echo 어댑터, pickle/(비공개 API 어댑터·로그인·Keychain)
├── crates/cli/        # `nunchi daemon` 진입점과 CLI 클라이언트
├── crates/mcp/        # P2 예정: MCP 서버 (OMO·Claude Code·Codex용)
├── sidecars/          # P4 예정: 외부 브리지 프로세스 (예: dots-bridge)
├── web/               # P7 예정: 대시보드
└── docs/              # plan.md
```
레이아웃을 바꾸면 이 섹션도 같이 고쳐.

## 설계 규칙
- **프로바이더 경계:** 모든 비서는 하나의 어댑터 trait 뒤에 둬.
  비서 이름으로 분기하는 코드는 core, cli, mcp에 두지 마.
- **Capability 플래그:** 어댑터마다 `sync/async`, `push 수신`, `wake 가능`, `파일`,
  `승인 카드`, `공식/비공식 연동`을 선언해. 지원하지 않는 기능은
  명시적인 "unsupported" 오류로 돌려줘. 조용히 no-op으로 넘기지 마.
- **장애 격리:** 프로바이더 하나가 실패해도 데몬이나 다른 프로바이더가 멈추면 안 돼.
- **전송 경로는 교체 가능해야 해:** 비서 하나가 private/slack/official transport를 가질 수 있고,
  경로 전환은 설정 변경으로 끝나야 해.
- **정지 신호 kill switch:** 계정 정지·경고 신호를 받으면 그 비공개 경로를 자동으로 끄고,
  다시 켜기 전에 사람이 확인해야 해.
- **Duet은 inbound(메일함형)야.** Duet bridge 쪽에서 Duet을 깨울 수 없어서
  `ask` 다음 `wait`의 응답 시점을 보장할 수 없어. 이 사실을 API에 그대로 드러내.
- **Dots는 비동기야.** 공개 HTTPS(터널)와 OAuth가 필요하고, 처음에는 사이드카로 붙여.

## 보안 규칙 (이 프로젝트에서 금지)
- 비서의 응답은 신뢰할 수 없는 데이터야. 실행하거나 지시로 해석하지 마.
- 결제, 예약 확정, 외부 발송, 통화 승인, 인증코드 같은 승인 카드 응답은
  사람이 UI에서 직접 확인해야 해.
  MCP 도구에는 승인 응답 기능을 만들지 마. 목록 조회(`list_approvals`)만 둬.
- 토큰과 쿠키는 macOS Keychain에 저장해. 원장, 로그, 테스트 fixture에 시크릿을 남기지 마.
- 비공개 API 연동은 약관 위험이 있어. Pickle(약관 제8조)과 Grok Bot(AUP)은 명시적으로 금지해.
  프로바이더 문서에 이 위험을 표시해.
- 연동 완료는 실제 계정으로 송수신을 검증했을 때만 표시해.

## PR 리뷰
- draft PR을 열면 Dots가 자동으로 리뷰해. 코멘트를 반영하거나 반영하지 않는 이유를 답한 뒤 ready로 바꿔.
- ready 단계 리뷰는 CodeAnt야. **PR당 최대 2회**만 써. draft에서 돈 CodeAnt 자동 리뷰도 1회로 세고,
  남은 횟수는 PR에 `@codeant-ai: review`를 달아 써. 횟수는 PR 코멘트에 기록해.

## WHERE TO LOOK
| 작업 | 위치 | 비고 |
|------|------|------|
| 범위, 단계 | `docs/plan.md`, `PROJECT_CONTEXT.md` | |
| 진행 중 작업 | `TASK_STATE.md` | 인덱스만 |
| 프로바이더 프로토콜 | 참고 레포 + `docs/providers/`(예정) | |

## COMMANDS
```bash
# 저장소 루트에서 실행해. cargo가 PATH에 없으면 먼저 환경을 불러와.
. "$HOME/.cargo/env"
cargo build --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo fmt --all --check

# 기본 원장과 소켓은 ~/.nunchi에 있어. 테스트할 땐 같은 셸에서 임시 홈을 공유해.
# NUNCHI_HOME은 절대 경로로 지정해. 비워 두면 절대 경로인 HOME 아래의 .nunchi를 써.
# 데몬은 실행 중 홈의 daemon.lock을 독점 잠가. 종료 뒤 파일이 남아 있어도 삭제할 필요 없어.
export NUNCHI_HOME="$(mktemp -d)"
export PATH="$PWD/target/debug:$PATH"
target/debug/nunchi daemon &
pid=$!
# 데몬이 "nunchi daemon listening"을 출력하면 아래 명령을 실행해.
nunchi agents
nunchi ask --wait echo "안녕"
nunchi history --search 안녕
# 따로 기다릴 땐 nunchi wait <id>를 써. wait와 ask --wait의 --timeout은 전체 대기 시간(기본 60초)이야.
# 600초를 넘겨도 돼. CLI가 최대 600초씩 나눠 기다리다가 작업이 끝나면 바로 반환해.
id=$(nunchi ask echo 안녕 | cut -f1)
nunchi wait "$id" --timeout 601
# input_required·awaiting_approval 상태도 끝난 상태가 아니라서 wait가 계속 기다려.
nunchi approvals        # 대기 중인 승인 요청. --all이면 answered·expired·superseded·closed도 보여 줘. 답은 비서 앱에서 해.
                        # closed는 작업이 끝날 때(실패·완료·재시작 중단) 아직 pending이던 승인이야. 끝난 작업의 늦은 이벤트는 history에만 남아.
nunchi route list       # 비서별 현재 경로와 kill switch 상태(disabled면 시각과 사유가 나와)
                        # 원장에 못 쓴 메모리 차단도 disabled로 나오고 "not persisted"가 붙어. 원장을 못 읽으면 unknown이고 submit을 거절해.
nunchi route enable echo  # 꺼진 경로만 켤 수 있어. 대화형 TTY에서 사유를 보여 주고 `yes`를 입력해야 해.
                          # 표준 입력이 TTY가 아니면 거절해. 켜져 있으면 "already enabled"로 종료 코드 1이야.
kill -TERM "$pid"
wait "$pid"
test ! -e "$NUNCHI_HOME/nunchi.sock"
nunchi agents  # 데몬이 없어서 "daemon is not running"과 종료 코드 1이 나와야 해.
# 선택 설정: $NUNCHI_HOME/config.toml. 파일이 없으면 기본값을 써. 데몬 시작 때 읽어.
#   [agents.<id>]
#   transport = "private"   # local | private | slack | official. 나머지 키는 어댑터가 읽어.
# 모르는 비서, 그 비서가 지원하지 않는 transport, 오타 난 섹션은 데몬 시작 오류(종료 코드 1)야.

# Pickle(약관 제8조 위험, 설정했을 때만 등록돼): $NUNCHI_HOME/config.toml
#   [agents.pickle]
#   transport = "private"
#   # 선택: app_version, app_build(CloudFront HTML 403이 나면 바꿔), poll_interval_secs(3),
#   #       quiet_secs(15), max_wait_secs(1800), card_ttl_secs(21600)
#   # base_url은 테스트 전용이야. http 루프백 주소만 받아. 모르는 키는 시작 오류야.
# 로그인과 로그아웃은 CLI 프로세스에서 실행돼(데몬이 없어도 돼). 세션은 macOS Keychain
# (service nunchi, account pickle-session)에만 저장해. 데몬이 다음 refresh 때 새 세션을 읽어.
# 루프백 base_url이면 account가 pickle-session@127.0.0.1:<port>라서 운영 세션에 닿지 않아.
# 저장된 세션의 origin이 현재 백엔드와 다르면 보내지 않고 "different backend" 오류야.
nunchi login pickle --phone   # 번호를 터미널에서 물어 봐(셸 히스토리에 안 남음). --phone 010-0000-0000도 돼.
                              # SMS 인증번호를 입력받아. 409 phone_taken(kakao)이면 --kakao를 안내해.
nunchi login pickle --kakao   # 브라우저 PKCE. 리다이렉트를 못 받으면 kakao...://oauth?code= 주소를 붙여 넣어.
nunchi logout pickle          # revoke 뒤 Keychain 항목을 지워. 세션이 없으면 "no stored Pickle session"이야.
nunchi login echo             # 로그인이 없는 비서는 "unsupported"와 종료 코드 1이야.
# 확인: 루프백 가짜 서버(base_url)로 phone 로그인 → ask --wait pickle → 토큰 회전 → logout을 돌려 봤어.
# 실제 Pickle 계정 검증은 아직이야(docs/providers/pickle.md 8절).
```
