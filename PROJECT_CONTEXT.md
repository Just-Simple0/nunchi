# Project context

## Purpose
nunchi는 이미 있는 AI 비서들을 한곳에서 관리하는 허브야.
OMO, Claude Code, Codex 같은 에이전트 하네스나 사람이 하나의 인터페이스로
여러 비서에게 작업을 맡기고, 진행 상태, 결과, 승인 요청, 대화 기록을 모아서 봐.
장기 방향은 비서를 직접 만드는 게 아니라 비서들을 통합 관리하는 거야.
새 비서가 나와도 어댑터만 추가하면 붙일 수 있어야 해.

## Team and roles
- 1인 프로젝트(solo). 소유자가 기획, 개발, 검증을 모두 맡아.
- 주 사용 환경: macOS, Herdr + OMO + Ovis. 장기적으로는 GUI도 중요해.

## Architecture overview
- **Core 데몬 (Rust):** 작업·대화 원장과 프로바이더 레지스트리를 관리해.
  종료할 때 진행 중인 어댑터 전송을 취소하고 종료를 확인한 뒤 미완료 작업을 실패로 기록해.
  승인 대기열과 Keychain 저장은 P1부터야.
  Dots 같은 비동기 푸시를 받으려면 상주 프로세스가 있어야 해.
- **클라이언트 (모두 얇게):**
  - CLI `nunchi`: `daemon`, `agents`, `ask`, `status`, `wait`, `history`. `login`과 `logout`은 예정이야.
    `wait`와 `ask --wait`는 `--timeout`이 600초를 넘으면 남은 시간만큼 대기를 이어 가.
  - MCP 서버(P2 예정): `list_agents`, `send_task`, `get_status`, `get_result`,
    `get_history`, `list_approvals` (승인 응답 도구는 두지 않음)
  - 웹 대시보드(P7 예정): 비서별 채팅방, 통합 채팅방, 연결 상태, 작업 목록,
    승인함, 파일, 검색
- **Provider Adapter:** 공통 trait과 capability 플래그. 지원하지 않는 기능은 명시적으로 오류를 돌려줘.
- **사이드카:** Rust 밖에 있는 브리지(dots-bridge 등)는 별도 프로세스로 띄우고 HTTP로 연결해.

## External systems
| 서비스 | 역할 | 1차 경로 | 대체 경로 | 비고 |
|---|---|---|---|---|
| Pickle | 예약, 구매, 전화, 메일 대행 | 비공개 앱 API (oheasy 참고), polling | Slack | 약관 제8조가 앱 외 접근 금지 |
| Meta Muse | 개인 에이전트 | 브라우저 로그인 세션 (oheasy 참고) | Slack 또는 공식 Connector(MCP) | Muse 약관이 Meta 약관을 따르고, Meta 약관은 무허가 자동 접근과 역분석을 금지해(`docs/providers/muse.md`) |
| Grok Bot (xAI) | 상시 실행 에이전트 앱 | 데스크톱 앱 연동 (oheasy 참고) | Slack 또는 커스텀 MCP 커넥터 | **MVP 제외**(검증 계정 없음). AUP가 무단 자동 접근 금지 |
| OpenAI Dots | 상시 실행 클라우드 에이전트 | MCP Events(webhook) + OAuth, 공개 HTTPS 필요 | Slack(공식 지원) | dots-bridge(Python) 사이드카로 시작 |
| Claude Duet | Anthropic 클라우드 비서 | 원격 MCP 커넥터 (Cloudflare Worker) | - | 외부에서 깨울 수 없음. 점검 주기 몇 시간 |
| Slack | 대체 전송로, 사람 공유 | nunchi Slack 봇 | - | 비서별 Slack 응답과 봇 메시지 반응은 검증 필요 |
| macOS Keychain | 시크릿 저장 | 시스템 API | |

참고 레포:
- https://github.com/fivetaku/oheasy
- https://github.com/uezo/dots-bridge
- https://github.com/calebgrimes/claude-duet-bridge

참고 레포 3개는 모두 MIT야. 코드를 옮길 때는 `docs/plan.md`의 코드 출처 정책을 따라.

## 범위
- MVP: Pickle·Muse·Dots·Duet 연동, 통합 CLI, MCP 서버, 웹 대시보드,
  사용자 승인 처리, 작업 이력
- 1차 목표: MCP 서버까지 완성해서 기존 OMO 환경에서 비서를 부를 수 있는 상태
- 추후: Grok Bot 연동(계정이 생기면), 최적 에이전트 자동 선택, 에이전트 간 자율 협업,
  Telegram·Slack 연동, macOS 네이티브 앱, Windows·Linux 공식 지원

## Glossary
- **프로바이더(Provider):** 연동 대상 AI 비서 하나와 그 어댑터
- **Capability:** 프로바이더별 지원 기능 플래그 (sync/async, push, wake, 파일, 승인, 공식 여부)
- **원장(Ledger):** 보낸 작업, 받은 응답, 진행 상태를 시간순으로 쌓는 로컬 기록
- **승인 카드:** 결제, 발송, 인증코드처럼 사람이 확인해야 진행되는 요청
- **Transport(전송 경로):** 비서와 주고받는 방식. private(비공개 API) / slack / official(공식 MCP)
- **Inbound 프로바이더:** 메시지를 남겨둘 수는 있지만 응답 시점을 보장할 수 없는 비서 (Duet)
- **사이드카:** Core 밖에서 도는 보조 브리지 프로세스

## Source locations
- 에이전트 가이드: `AGENTS.md`
- 개발 계획: `docs/plan.md`
- 작업 상태: `TASK_STATE.md`
- 소스: `crates/core/`(Hub·원장·IPC), `crates/providers/`(내장 echo), `crates/cli/`(데몬 진입점·CLI)
