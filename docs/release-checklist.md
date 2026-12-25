# 배포 점검표 (P8)

새 버전을 운영 홈에 설치하기 전후에 봐. 표의 "최근 결과"는 마지막으로 확인한 날짜와 커밋이야. 확인하지 않은 칸을 통과로 적지 마.
명령의 `nunchi`는 설치된 바이너리(`$NUNCHI_HOME/bin/nunchi`)야. PATH에 없으면 전체 경로로 실행해. `NUNCHI_HOME`을 정하지 않았으면 `~/.nunchi`로 바꿔 써.

## 1. 코드
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 네 게이트 통과 | `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo build --workspace --locked`, `cargo test --workspace --locked` | 2026-12-25 `e03cf98`: 통과(테스트 471건) |
| `main`의 CI 통과 | GitHub Actions `rust` | 2026-12-25 `e03cf98`: 통과 |
| 외부 라이브러리의 알려진 취약점 | Rust는 CI `Audit`(job `dependencies`)가 `Cargo.lock`을 검사(로컬은 표 아래 명령). Dots 브리지의 `installed.txt`는 OSV에 조회하고, 취약점이 있는 옛 버전도 넣어 검사가 동작하는지 함께 확인 | 2026-12-25 `e03cf98`: Rust 351개, Python 63개에서 0건. `dots-bridge` 자체는 이 방법으로 확인하지 못함. 2026-12-25 `47278b1`: cargo-deny 0.22.2 통과(로컬) |
| 옮긴 코드의 출처와 고지 | `THIRD_PARTY_NOTICES.md` | 2026-12-25 `e03cf98`: oheasy, openpickle, dots-bridge, htmx 항목이 있음 |

의존성 검사를 로컬에서 돌릴 때는 저장소 루트에서 아래를 실행해(Apple Silicon, `cargo`가 PATH에 있어야 해). 도구, 권고 목록, 크레이트를 모두 임시 폴더에 받아서 500MB쯤 써. 끝나면 휴지통으로 옮기니, 공간은 휴지통을 비워야 돌아와. 마지막 줄이 `audit exit 0`이면 통과야. 취약점, `deny.toml`에서 허용하지 않은 라이선스, crates.io가 아닌 출처가 있으면 실패해. 관리 중단(unmaintained), unsound, yanked는 경고만 떠. 설정은 `deny.toml`이야.

```bash
d=$(mktemp -d)
curl -fsSL -o "$d/cargo-deny.tar.gz" https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.2/cargo-deny-0.22.2-aarch64-apple-darwin.tar.gz
echo "901e729e66a544985d85762b75d6e109e06a67372c8176a4faf7ef30ec2468cd  $d/cargo-deny.tar.gz" | shasum -a 256 -c - &&
  tar -xzf "$d/cargo-deny.tar.gz" -C "$d" &&
  CARGO_HOME="$d/cargo-home" "$d/cargo-deny-0.22.2-aarch64-apple-darwin/cargo-deny" --all-features --locked check -W unmaintained -W unsound advisories licenses sources
echo "audit exit $?"
/usr/bin/trash "$d"
```

## 2. 시크릿
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 형식이 알려진 토큰 | 저장소의 모든 기록, 운영 로그·설정·원장을 형식으로 검색 | 2026-12-25 저장소와 운영 홈 `d583755`: 0건 |
| nunchi가 만든 토큰과 키(형식 없음) | Keychain의 값과 비교하고 항목 이름과 개수만 출력. 심어 둔 가짜 값이 잡히는지도 확인 | 2026-12-25 저장소 `e03cf98`, 운영 홈 `d583755`: nunchi 홈, 로그, 원장, 저장소의 모든 기록에서 0건. 붙여 넣은 Muse 쿠키가 프로젝트 폴더 안, git이 무시하는 다른 도구의 파일 1개에 남아 있어 휴지통으로 옮김(비우기는 사람이). 쿠키를 붙여 넣는 도구가 내용을 저장하는지 확인해 |
| 파일 권한 | 홈 `0700`, 설정·로그·원장 `0600` | 2026-12-25 `e03cf98`: 운영 원장과 부속 파일이 `0600` |

## 3. 장애 격리
자동 테스트가 지켜. 비서 하나가 멈추거나 이벤트를 쏟아낼 때, inbox serve가 강제로 죽을 때, 경로 하나가 꺼졌을 때 나머지가 동작해야 해. 데몬이 멈춘 동안에는 작업을 처리하지 못하고 inbox serve는 503으로 답해. 데몬이 강제로 죽어도 다시 뜨면 기록과 수령을 기다리던 inbox 작업이 남아 있어야 해
(`crates/core/tests/isolation.rs`, `crates/core/tests/routes.rs`, `crates/cli/tests/restart.rs`, `crates/cli/src/inbox/tests/processes.rs`).

## 4. 서명과 Keychain
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 서명한 빌드의 Keychain 읽기·쓰기 | 임시 홈과 시험용 항목으로 확인. 운영 항목은 쓰지 않아 | 2026-12-25 `e03cf98`: Apple Development 인증서와 hardened runtime으로 서명해 만들기, 읽기, 교체, 삭제 통과. 서명 없는 빌드와 서로의 항목도 읽음. 운영 설치본은 서명 없는 빌드(ad-hoc) |

공증(notarization)과 공개 배포는 이번 범위가 아니야.

## 5. 설치
1. 진행 중인 작업이 없는지 봐. `nunchi web`의 작업 목록에서 "진행 중"과 "내 확인 필요"를 확인해. 데몬을 다시 켜면 진행 중이던 작업은 실패로 끝나고 다시 보내지 않아. 공식 경로의 inbox 작업(Pickle, Duet)은 예외라서, 비서가 받기 전이든 받은 뒤든 재시작 때문에 실패하지 않아. 다만 기한은 계속 흘러서, 지나면 만료되거나 다시 대기로 돌아가.
2. 디스크 여유를 확인해(`df -h`). 가득 차면 원장에 기록하지 못해. 2026-12-25에 시험용 빌드가 디스크를 채워 284MiB만 남은 적이 있어. 운영 Mac에서 빌드할 때는 20GB 이상 비워 둬.
3. 지금 바이너리(`$NUNCHI_HOME/bin/nunchi`)를 따로 복사해 둬. 문제가 생기면 `<복사본> service install <비서들>`로 되돌려. 새 버전이 원장 스키마를 올렸으면 옛 바이너리는 그 원장을 열지 못해. `idempotency_key`가 들어간 빌드(#34)는 데몬이 처음 뜰 때 스키마를 3에서 4로 저절로 올리니, 그 전 빌드로 되돌리려면 올리기 전의 원장이 필요해. 설치 전에 `(umask 077; sqlite3 "$NUNCHI_HOME/ledger.db" ".backup '<복사본 경로>'")`로 복사해 둬(데몬이 떠 있어도 돼). 되돌릴 때는 데몬이 멈춘 상태에서 복사본으로 바꾸고 옛 `ledger.db-wal`과 `ledger.db-shm`을 치워. 올린 뒤에 생긴 작업 기록과 경로 차단은 복사본에 없으니, 바꾸기 전에 `nunchi route list`에 꺼진 경로가 없는지 봐. 또 `config.toml`에 옛 빌드가 모르는 설정이 있으면 시작하지 못하니 설치 전에 확인해. 옛 빌드는 차단 표식 파일을 모르니 되돌리기 전에 홈에 `route-block.*.json`이 있는지 보고(또는 `nunchi route list`), 하나라도 있으면 사람의 확인 없이 경로가 열리니 되돌리지 마.
4. `cargo build --release --locked -p nunchi-cli`로 빌드하고 `target/release/nunchi service install <비서들>`을 실행해. 설치된 비서를 모두 적어. 종료 코드가 0인지 봐. 0이 아니면 해시가 같아도 옛 프로세스가 돌고 있을 수 있어.
5. 데몬과 CLI는 같은 빌드로 맞춰. IPC 프로토콜 번호가 다르면 모든 요청을 거절해. 번호가 같아도 옛 데몬은 새로 생긴 요청이나 필드를 거절할 수 있고, 나머지는 동작해서 빌드가 다른 걸 모르고 지나칠 수 있어. 그러니 7번의 해시로 확인해.
6. `$NUNCHI_HOME/bin/nunchi service status`의 종료 코드가 0이고 모든 프로세스가 `answering=true`인지 봐.
7. 설치된 파일의 해시가 빌드와 같은지 봐(`shasum -a 256 target/release/nunchi $NUNCHI_HOME/bin/nunchi`).
8. `$NUNCHI_HOME/bin/nunchi ask --wait echo "확인"`을 실행해 왕복을 확인해. 출력에 `completed`가 있어야 해.

## 6. 설치한 뒤
| 확인 | 최근 결과 |
|---|---|
| 다시 로그인한 뒤 모든 프로세스가 저절로 뜸(#47) | 2026-12-25: 재부팅 뒤 로그인하자 4개 모두 저절로 시작(`d583755`). `e03cf98`까지 자동 실행 코드는 그대로 |
| 쓰는 비서마다 실계정 왕복 한 번 | 2026-12-25 `e03cf98`: Muse, Pickle, Duet, Dots 모두 통과. Dots는 활성 구독이 없어 첫 시도가 실패했고, 다시 구독한 뒤 통과. 보내기 전에 `nunchi dots subscriptions`로 확인해 |
| 공개한 경로가 필요한 것뿐인지 사람이 확인(`tailscale funnel status`) | 2026-12-25 `e03cf98`: 설치 직후에는 공개한 경로 없음. 그 뒤 왕복을 확인하려고 의도한 8개 경로만 열었고, 인증 없는 요청은 401로 거절하는 걸 확인 |

## 사람이 직접 하는 일
경로 다시 켜기(`nunchi route enable <비서>`), `nunchi service uninstall`(포트가 풀리니 Funnel 경로를 먼저 닫아), Funnel 열고 닫기, 운영 키 교체, 승인 답변.
