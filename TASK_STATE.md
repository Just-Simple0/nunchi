# Task state

## Snapshot
- Date: `2026-12-19`
- Base ref: `main` (커밋 없음, 원격 없음)
- Current branch: `chore/project-init`

## Active items

| Item | Owner | Status | Next action | Evidence |
| --- | --- | --- | --- | --- |
| P0 참고 레포 분석 | 소유자 | todo | oheasy, dots-bridge, claude-duet-bridge의 프로토콜, 인증, 라이선스를 정리해 `docs/providers/`에 노트 작성 | - |
| P0 MVP 문서 | 소유자 | todo | `docs/mvp.md` 작성: 범위, 단계 순서, 프로바이더별 capability 표 | - |
| P0 Cargo 워크스페이스 골격 | 소유자 | todo | `crates/{core,providers,cli,mcp}` 생성, build/test 명령을 확인해 AGENTS.md에 기록 | - |
| P1 공통 어댑터 trait + 데몬 | 소유자 | todo | trait, capability, 원장, Keychain 저장 설계 | - |
| P4 MCP 서버 (Pickle·Muse 먼저) | 소유자 | todo | P1 다음에 진행. OMO에 등록해서 실제로 호출되는지 확인 | - |
| P2 Dots 연동 | 소유자 | todo | dots-bridge 사이드카, 터널, OAuth 구성 | - |
| P3 Duet 연동 (inbound 범위) | 소유자 | todo | 메시지 남기기와 수신만 구현 | - |

단계 순서(제안): P0 → P1 → P4 → P2 → P3 → P5(대시보드) → P6(보안·통합 테스트·배포)

## Recently done
- 2026-12-19 project-init: 저장소 초기화(solo), `AGENTS.md`, `PROJECT_CONTEXT.md`, `TASK_STATE.md` 작성
