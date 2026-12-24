# 배포 점검표 (P8)

새 버전을 운영 홈에 설치하기 전후에 봐. 표의 "최근 결과"는 마지막으로 확인한 날짜와 커밋이야. 확인하지 않은 칸을 통과로 적지 마.

## 1. 코드
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 네 게이트 통과 | `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo build --workspace --locked`, `cargo test --workspace --locked` | 배포할 커밋에서 다시 확인 |
| `main`의 CI 통과 | GitHub Actions `rust` | 배포할 커밋에서 다시 확인 |
| 외부 라이브러리의 알려진 취약점 | `Cargo.lock`과 Dots 브리지의 `installed.txt`를 OSV에 조회. 취약점이 있는 옛 버전도 넣어 검사가 동작하는지 함께 확인 | 2026-12-25: Rust 348개, Python 63개에서 0건. `dots-bridge` 자체는 이 방법으로 확인하지 못함 |
| 옮긴 코드의 출처와 고지 | `THIRD_PARTY_NOTICES.md` | 배포할 커밋에서 다시 확인 |

## 2. 시크릿
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 형식이 알려진 토큰 | 저장소의 모든 기록, 운영 로그·설정·원장을 형식으로 검색 | 2026-12-25: 0건 |
| nunchi가 만든 토큰과 키(형식 없음) | Keychain의 값과 비교하고 항목 이름과 개수만 출력 | 아직 |
| 파일 권한 | 홈 `0700`, 설정·로그·원장 `0600` | 2026-12-25: 설치된 `d583755`는 원장이 `0644`. `921fdf8`부터 데몬이 `0600`으로 바꿔 |

## 3. 장애 격리
자동 테스트가 지켜. 비서 하나가 멈추거나 이벤트를 쏟아낼 때, 데몬이나 inbox serve가 강제로 죽을 때, 경로 하나가 꺼졌을 때 나머지가 동작해야 해
(`crates/core/tests/isolation.rs`, `crates/core/tests/routes.rs`, `crates/cli/tests/restart.rs`, `crates/cli/src/inbox/tests/processes.rs`).

## 4. 서명과 Keychain
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 서명한 빌드의 Keychain 읽기·쓰기 | 임시 홈과 시험용 항목으로 확인. 운영 항목은 쓰지 않아 | 아직. 지금 설치본은 정식 서명이 없어(ad-hoc) |

공증(notarization)과 공개 배포는 이번 범위가 아니야.

## 5. 설치
1. 진행 중인 작업이 없는지 봐. 데몬을 다시 켜면 진행 중이던 작업은 실패로 끝나.
2. 디스크 여유를 확인해(`df -h`). 가득 차면 원장에 기록하지 못해. 2026-12-25에 시험용 빌드가 디스크를 채워 284MB만 남은 적이 있어. 운영 Mac에서 빌드할 때는 20GB 이상 비워 둬.
3. 지금 바이너리(`$NUNCHI_HOME/bin/nunchi`)를 따로 복사해 둬. 문제가 생기면 이 파일로 다시 설치해.
4. 릴리스 빌드로 `nunchi service install <비서들>`을 실행해. 설치된 비서를 모두 적어.
5. 데몬과 CLI는 같은 빌드로 맞춰. 버전이 다르면 데몬이 요청을 실행하지 않고 거절해.
6. `nunchi service status`의 종료 코드가 0이고 모든 프로세스가 `answering=true`인지 봐.
7. 설치된 파일의 해시가 빌드와 같은지 봐.
8. `nunchi ask --wait echo "확인"`으로 왕복을 확인해.

## 6. 설치한 뒤
| 확인 | 최근 결과 |
|---|---|
| 다시 로그인한 뒤 모든 프로세스가 저절로 뜸(#47) | 아직 |
| 쓰는 비서마다 실계정 왕복 한 번 | 배포할 때 확인 |
| 공개한 경로가 필요한 것뿐인지 사람이 확인(`tailscale funnel status`) | 배포할 때 확인 |

## 사람이 직접 하는 일
경로 다시 켜기(`nunchi route enable`), `nunchi service uninstall`, Funnel 열고 닫기, 운영 키 교체, 승인 답변.
