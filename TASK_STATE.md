# Task state

## Snapshot
- Date: `2026-12-23`
- Base ref: `main` (`ee89f6c`)
- Current branch: `docs/task-state-20261223`

## Active items

| Item | Owner | Status | Next action | Evidence |
| --- | --- | --- | --- | --- |
| P0 기반 | 소유자 | done | Keychain 저장은 P1으로 이동 | `ed54ad9`, `AGENTS.md` COMMANDS |
| Slack 사전 검증 | 소유자 | todo | 각 경로 개발이 끝난 뒤 비서별 Slack 응답 여부와 봇 메시지에 반응하는지 확인 | - |
| P1 Pickle (비공개) | 소유자 | blocked | 2026-12-19 새 로그인에 `401 app_proof_required`가 와서 세션을 만들 수 없어(전환 규칙 2). P2 다음에 P2b Pickle inbox로 대체(`docs/providers/pickle-inbox.md`) | `docs/providers/pickle.md` 현재 상태 |
| P2 MCP 서버 → OMO 연결 | 소유자 | done (#11 병합) | Codex 왕복 재확인(한도 해제 뒤) | `.omo/evidence/p2-mcp-clients-qa.txt`, `crates/mcp` |
| P2b Pickle REST inbox | 소유자 | done (#17·#23 병합, 2026-12-21 실계정 왕복 확인) | 부작용 있는 작업 전에 #20 9·14·15번, 나머지 #19·#20 | `docs/providers/pickle-inbox.md` 7절 |
| P3 Muse (비공개) | 소유자 | done (#27 병합, 2026-12-22 실계정 왕복 확인) | 부작용 있는 작업 전에 #34(core 멱등 키로 범위 변경, 보류). 나머지 후속 #28~#33, 8절 미확인 항목(정지 응답 모양 등) | `docs/providers/muse.md` 8절, `.omo/evidence/p3-muse-live.txt` |
| P4 Dots (공식) | 소유자 | done (PR #36, 2026-12-22 실계정 왕복 확인) | 후속 #39(serve 시작 구간 잠금·스키마 변경 대비), push 메시지·늦은 답 붙이기(설계 0·5절). #37은 PR #38로 완료 | `docs/providers/dots.md` 8절, `.omo/evidence/p4-dots-live.md` |
| P5~P8 | 소유자 | todo | Duet → Slack 경로 → 대시보드 → 보안·배포 | `docs/plan.md` |

단계와 완료 기준: `docs/plan.md`

## Recently done
- 2026-12-23 #37 완료(PR #38 병합 `ee89f6c`): `nunchi dots rotate-key <owner|api|storage>`, 회전 절차 Funnel 단계, owner-key·revoke 테스트. 게이트 리뷰·민감 리뷰 3차(fable 단독, astra 한도로 사용자 결정) APPROVE, CodeAnt 1/2 Low Risk. CI의 macOS 잠금 경쟁 플레이크는 rotate 테스트 자식 프로세스 격리로 해결. #34는 core 멱등 키(`idempotency_key`)로 범위를 바꿔 보류
- 2026-12-22 P4 Dots 연동 완료: dots-bridge 사이드카(Unix 소켓, Funnel 443 경로 분기). 운영 홈에서 CLI `ask --wait`와 OMO MCP `send_task` completed, 진행(progress) 이벤트까지 원장 기록. 게이트 리뷰 6차·민감 리뷰 3차(fable·astra) APPROVE
- 2026-12-22 P3 Muse 연동 완료: 게이트 리뷰 11차·민감 리뷰 4차(fable·astra) APPROVE, 운영 홈에서 CLI `ask --wait`와 OMO MCP `send_task` → `get_result` completed
- 2026-12-21 P2b 연동 완료: 운영 홈에서 OMO `send_task` → 피클 예약 작업(claim·reply) → `get_result` completed. 저장소 공개 전환(#21, MIT)
- 2026-12-20 P2b 1단계 스파이크 통과: `nunchi inbox token`·`serve`, Funnel 경유 피클 셸 ping 200, 5분 예약 `check.sh` count 200(auth=true)
- 2026-12-20 P2 MCP 서버 구현(`nunchi mcp`, 도구 6개, 신뢰 불가 데이터 울타리)과 클라이언트 QA: OMO·Claude Code·agy에서 실제 데몬을 거친 send_task → echo 왕복 확인, Codex는 등록만(모델 사용 한도)
- 2026-12-19 Pickle 비공개 경로 로그인 차단(`app_proof_required`) 확인: `ApiError::LoginBlocked` 분류와 kill switch 연결, 전환 규칙 2 적용, 대체 경로를 P2b 원격 MCP 커넥터로 계획
- 2026-12-19 P0 기반 완료: 테스트 32개 통과, CLI로 echo 왕복·한국어 검색·데몬 종료 확인
- 2026-12-19 Grok Bot은 검증 계정이 없어 MVP에서 빼고 추후로 이동
- 2026-12-19 레퍼런스 조사와 계획 재수립: 비공개 API 우선, 막히면 Slack 전환으로 결정 (`docs/plan.md`)
- 2026-12-19 project-init: 저장소 초기화(solo), `AGENTS.md`, `PROJECT_CONTEXT.md`, `TASK_STATE.md` 작성
