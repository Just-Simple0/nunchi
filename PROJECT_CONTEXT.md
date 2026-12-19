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
- **Core 데몬 (Rust):** 상주 프로세스. 작업·대화 원장, 승인 대기열,
  프로바이더 레지스트리, Keychain 시크릿 접근을 맡아.
  Dots 같은 비동기 푸시를 받으려면 상주 프로세스가 있어야 해.
- **클라이언트 (모두 얇게):**
  - CLI `nunchi`: `login`, `status`, `ask`, `wait`, `history`, `logout`
  - MCP 서버: `list_agents`, `send_task`, `get_status`, `get_result`,
    `get_history`, `list_approvals` (승인 응답 도구는 두지 않음)
  - 웹 대시보드: 비서별 채팅방, 통합 채팅방, 연결 상태, 작업 목록,
    승인함, 파일, 검색
- **Provider Adapter:** 공통 trait과 capability 플래그. 지원하지 않는 기능은 명시적으로 오류를 돌려줘.
- **사이드카:** Rust 밖에 있는 브리지(dots-bridge 등)는 별도 프로세스로 띄우고 HTTP로 연결해.

## External systems
| 서비스 | 역할 | 연동 방식 | 비고 |
|---|---|---|---|
| Pickle | 예약, 구매, 전화, 메일 대행 | 앱과 같은 비공개 API (oheasy 참고) | 비공식. 약관상 제재 위험 |
| Muse (muse.ai) | 이미지 등 생성 | 브라우저 로그인 세션 (oheasy 참고) | 비공식 |
| Grok Bot | 대화형 비서 | macOS 앱 연동 (oheasy 참고) | oheasy에 있는 기능. 지원 범위 미정 |
| OpenAI Dots | 상시 실행 클라우드 에이전트 | MCP Events + OAuth, 공개 HTTPS 필요 | dots-bridge(Python) 사이드카로 시작 |
| Claude Duet | Anthropic 클라우드 비서 | 원격 MCP 커넥터 (Cloudflare Worker) | 외부에서 깨울 수 없음. inbound/메일함형 |
| macOS Keychain | 시크릿 저장 | 시스템 API | |

참고 레포:
- https://github.com/fivetaku/oheasy
- https://github.com/uezo/dots-bridge
- https://github.com/calebgrimes/claude-duet-bridge

참고 레포의 라이선스는 아직 확인하지 않았어. 확인 전에는 설계만 참고하고 코드는 옮기지 않아.

## 범위
- MVP: Pickle·Muse·Dots·Duet 연동, 통합 CLI, MCP 서버, 웹 대시보드,
  사용자 승인 처리, 작업 이력
- 1차 목표: MCP 서버까지 완성해서 기존 OMO 환경에서 비서를 부를 수 있는 상태
- 추후: 최적 에이전트 자동 선택, 에이전트 간 자율 협업,
  Telegram·Slack 연동, macOS 네이티브 앱, Windows·Linux 공식 지원

## Glossary
- **프로바이더(Provider):** 연동 대상 AI 비서 하나와 그 어댑터
- **Capability:** 프로바이더별 지원 기능 플래그 (sync/async, push, wake, 파일, 승인, 공식 여부)
- **원장(Ledger):** 보낸 작업, 받은 응답, 진행 상태를 시간순으로 쌓는 로컬 기록
- **승인 카드:** 결제, 발송, 인증코드처럼 사람이 확인해야 진행되는 요청
- **Inbound 프로바이더:** 메시지를 남겨둘 수는 있지만 응답 시점을 보장할 수 없는 비서 (Duet)
- **사이드카:** Core 밖에서 도는 보조 브리지 프로세스

## Source locations
- 에이전트 가이드: `AGENTS.md`
- 작업 상태: `TASK_STATE.md`
- 소스: 아직 없음 (계획: `crates/`, `sidecars/`, `web/`, `docs/`)
