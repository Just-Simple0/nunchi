# 배포 점검표 (P8)

새 버전을 운영 홈에 설치하기 전후에 봐. 표의 "최근 결과"는 마지막으로 확인한 날짜와 커밋이야. 확인하지 않은 칸을 통과로 적지 마.
명령의 `nunchi`는 설치된 바이너리(`$NUNCHI_HOME/bin/nunchi`)야. PATH에 없으면 전체 경로로 실행해. `NUNCHI_HOME`을 정하지 않았으면 `~/.nunchi`로 바꿔 써.

## 1. 코드
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 네 게이트 통과 | `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo build --workspace --locked`, `cargo test --workspace --locked` | 2026-12-26 `2dde224`: CI에서 통과. 2026-12-31 `a01ede0`에 0.3.1 버전 변경을 더한 상태: 로컬에서 통과 |
| `main`의 CI 통과 | GitHub Actions `rust` | 2026-12-26 `2dde224`: `rust`, `msrv`, `dots-bridge`, `Audit` 통과 |
| 외부 라이브러리의 알려진 취약점 | Rust는 CI `Audit`(job `dependencies`)가 `Cargo.lock`을 검사(로컬은 표 아래 명령). Dots 브리지의 설치 목록은 `scripts/audit-dots-bridge.sh`가 OSV에 조회해(CI `Audit`의 job `dots-bridge-list`). 취약점이 있는 옛 버전을 함께 물어 검사가 동작하는지도 확인해. 두 검사가 통과해야 Release가 초안을 만들어. 운영 홈의 `dots/venv/installed.txt`는 `dots-bridge` 줄을 빼고 목록의 버전과 같은지 봐 | 2026-12-25 `e03cf98`: Rust 351개, Python 63개에서 0건. `dots-bridge` 자체는 이 방법으로 확인하지 못함. 2026-12-25 `47278b1`: cargo-deny 0.22.2 통과(로컬) |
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
| 형식이 알려진 토큰 | 저장소의 모든 기록, 운영 로그·설정·원장을 형식으로 검색 | 2026-12-25 저장소와 운영 홈 `d583755`: 0건. 2027-01-01 `3cc0867`: 저장소의 모든 기록, 이슈와 PR 글, CI 로그, 릴리스, 운영 로그·설정·원장에서 0건 |
| nunchi가 만든 토큰과 키(형식 없음) | Keychain의 값과 비교하고 항목 이름과 개수만 출력. 심어 둔 가짜 값이 잡히는지도 확인 | 2026-12-25 저장소 `e03cf98`, 운영 홈 `d583755`: nunchi 홈, 로그, 원장, 저장소의 모든 기록에서 0건. 붙여 넣은 Muse 쿠키가 프로젝트 폴더 안, git이 무시하는 다른 도구의 파일 1개에 남아 있어 휴지통으로 옮김(비우기는 사람이). 쿠키를 붙여 넣는 도구가 내용을 저장하는지 확인해 |
| 파일 권한 | 홈 `0700`, 설정·로그·원장 `0600` | 2026-12-25 `e03cf98`: 운영 원장과 부속 파일이 `0600` |

## 3. 장애 격리
자동 테스트가 지켜. 비서 하나가 멈추거나 이벤트를 쏟아낼 때, inbox serve가 강제로 죽을 때, 경로 하나가 꺼졌을 때 나머지가 동작해야 해. 데몬이 멈춘 동안에는 작업을 처리하지 못하고 inbox serve는 503으로 답해. 데몬이 강제로 죽어도 다시 뜨면 기록과 수령을 기다리던 inbox 작업이 남아 있어야 해
(`crates/core/tests/isolation.rs`, `crates/core/tests/routes.rs`, `crates/cli/tests/restart.rs`, `crates/cli/src/inbox/tests/processes.rs`).

## 4. 서명과 Keychain
| 확인 | 방법 | 최근 결과 |
|---|---|---|
| 서명한 빌드의 Keychain 읽기·쓰기 | 임시 홈과 시험용 항목으로 확인. 운영 항목은 쓰지 않아 | 2026-12-25 `e03cf98`: Apple Development 인증서와 hardened runtime으로 서명해 만들기, 읽기, 교체, 삭제 통과. 서명 없는 빌드와 서로의 항목도 읽음. 운영 설치본은 서명 없는 빌드(ad-hoc) |

정식 서명(Developer ID)과 공증(notarization)은 하지 않기로 했어. 공개 배포는 7절을 봐.

## 5. 설치
1. 진행 중인 작업이 없는지 봐. `nunchi web`의 작업 목록에서 "진행 중"과 "내 확인 필요"를 확인해. 데몬을 다시 켜면 진행 중이던 작업은 실패로 끝나고 다시 보내지 않아. 공식 경로의 inbox 작업(Pickle, Duet)은 예외라서, 비서가 받기 전이든 받은 뒤든 재시작 때문에 실패하지 않아. 다만 기한은 계속 흘러서, 지나면 만료되거나 다시 대기로 돌아가.
2. 디스크 여유를 확인해(`df -h`). 가득 차면 원장에 기록하지 못해. 2026-12-25에 시험용 빌드가 디스크를 채워 284MiB만 남은 적이 있어. 운영 Mac에서 빌드할 때는 20GB 이상 비워 둬.
3. 되돌릴 준비를 해. 설치하기 전에 끝내야 해.
   - **바이너리:** 지금 쓰는 파일을 따로 복사해 둬. `nunchi service`로 띄웠으면 `$NUNCHI_HOME/bin/nunchi`야. 복사본 이름은 `nunchi`로 시작하게 짓고(예: `nunchi-0.2.0`) 절대 경로를 적어 둬. 터미널에서 띄웠으면 데몬이 떠 있을 때 아래 명령으로 실제 경로를 확인해 적어 두고, 그 파일을 복사해.
     ```bash
     lsof -a -p "$(lsof -t "${NUNCHI_HOME:-$HOME/.nunchi}/daemon.lock")" -d txt -Fn | sed -n 's|^n\(.*/nunchi\)|\1|p'
     ```
   - **원장 스키마:** 스키마가 같으면 원장은 그대로 두고, 옛 바이너리 복사본으로 4번부터 다시 하면 되돌아가. 새 버전이 스키마를 올렸으면 옛 바이너리는 그 원장을 열지 못해서, 옛 바이너리와 올리기 전의 원장 복사본이 둘 다 필요해. `idempotency_key`가 들어간 빌드(#34)는 데몬이 처음 뜰 때 스키마를 3에서 4로, 방이 들어간 빌드(#95)는 5로, 답 넘기기가 들어간 빌드(#96)는 6으로, 자동으로 넘기기가 들어간 빌드(#97)는 7로, 비서끼리 부탁하기가 들어간 0.3.0(#106)은 8로 저절로 올려. 8은 부탁 표(`agent_requests`)와 부탁하는 비서별 스위치(`request_senders`)를 더해. 0.3.1과 0.3.3은 스키마 8 그대로라, 이 버전들 사이에서 0.3.0까지 돌아갈 때는 옛 바이너리만 있으면 돼.
   - **원장 복사:** 0.2.0 이하(원장 스키마 7 이하)에서 올릴 때는 [install.ko.md](install.ko.md#업데이트)의 업데이트 안내에 있는 명령을 써. 검사까지 통과해야 `backup ok`가 나와. 0.3.0 이상에서 0.3.3으로 올릴 때는 복사하지 않아도 되고, 그 명령은 스키마 8 원장을 일부러 거절해. 그 밖의 경우에는 `(umask 077; sqlite3 "$NUNCHI_HOME/ledger.db" ".backup '<원장 복사본>'")`로 복사하고(데몬이 떠 있어도 돼), `sqlite3 'file:<원장 복사본>?mode=ro&immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`이 `ok`와 지금 스키마 번호를 내는지 봐. 아니면 설치하지 마. 이때 복사본 경로에는 영문, 숫자, `/`, `.`, `_`, `-`만 써. `?`, `#`, `%`가 있으면 검사가 다른 파일을 볼 수 있어.
   - 복사본에는 작업 내용이 그대로 들어 있으니 나만 읽을 수 있는 폴더(`chmod 700`)에 두고, 되돌릴 일이 없어지면 지워. 데몬을 다시 켜면 돌던 자동 넘기기는 멈추고 이어지지 않아.
4. `cargo build --release --locked -p nunchi-cli`로 빌드하고, 저장소 루트에서 아래를 실행해. `ref`는 지금부터 돌아야 할 바이너리야. 빌드하지 않고 받은 파일이면 그 절대 경로를 넣어. 8번까지 이 터미널에서 이어서 해.
   ```bash
   ref="$PWD/target/release/nunchi"
   home="${NUNCHI_HOME:-$HOME/.nunchi}"
   shasum -a 256 "$ref"
   ```
   Dots의 공식 경로를 쓰고 0.3.1 이하에서 올리면, 바꾸기 전에 [dots.md](providers/dots.md) 3절의 "이미 있는 가상환경 다시 만들기"를 3단계까지 하고 여기로 돌아와. 4단계의 시작은 여기서 바꾸는 것으로 대신하고, 나머지(Funnel 다시 열기와 확인)와 5단계는 아래 8번까지 통과한 뒤에 해. 명령의 `nunchi`에는 `"$ref"`를 써. 시험하지 않은 버전이 들어 있으면 `service install`이 아무것도 바꾸지 않고 거절하고, 터미널에서는 브리지가 시작하지 않아.
   그다음 지금 띄운 방식 그대로 바꿔.
   - **`nunchi service`:** `"$ref" service install <비서들>`을 실행해. 설치된 비서를 모두 적어. 종료 코드가 0인지 봐. 0이 아니면 해시가 같아도 옛 프로세스가 돌고 있을 수 있어.
   - **터미널:** 공개한 경로가 있으면 `tailscale funnel status`를 적어 두고 사람이 먼저 닫아. 데몬과 모든 serve를 끄고, 각 터미널에서 `ref`에 넣은 절대 경로로 모두 다시 띄워(`<ref의 경로> daemon`, `<ref의 경로> inbox serve <비서>`, Dots는 `<ref의 경로> dots serve`). 닫은 경로는 8번까지 통과한 뒤에 사람이 다시 열어.
5. 데몬과 CLI는 같은 빌드로 맞춰. IPC 프로토콜 번호가 다르면 모든 요청을 거절해. 번호가 같아도 옛 데몬은 새로 생긴 요청이나 필드를 거절할 수 있고, 나머지는 동작해서 빌드가 다른 걸 모르고 지나칠 수 있어. 그러니 7번의 해시로 확인해.
   - 0.3.3의 `history`와 `approvals`는 `include_details`가 `false`여도 보내. 0.3.1 데몬은 이 필드를 거절해서 새 클라이언트가 데몬을 다시 켜라고 알려 줘. 반대로 0.3.1 클라이언트는 새 데몬의 승인 요약이나 본문 없는 승인 기록을 읽지 못해. 이때는 CLI와 실행 중인 `web`, `mcp`도 데몬과 같은 빌드로 바꿔.
6. 모든 프로세스가 응답하는지 봐.
   - **`nunchi service`:** `"$home/bin/nunchi" service status`의 종료 코드가 0이고, 데몬과 설치한 비서가 빠짐없이 나오고, 모두 `answering=true`여야 해.
   - **터미널:** `service status`는 터미널에서 띄운 프로세스를 보지 않아. 설치한 서비스가 없으면 종료 코드 0으로 끝나지만 확인해 주는 건 없어. 대신 `"$ref" agents`에 비서가 나오는지 보고, serve마다 `curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8787/v1/ping`을 불러 봐(Duet은 `http://127.0.0.1:8788/duet/mcp`). 토큰 없이 불렀으니 `401`이면 응답하는 거야. Dots는 `"$ref" dots subscriptions`가 오류 없이 끝나야 해.
7. 돌고 있는 파일이 `ref`와 같은지 봐. 나온 해시가 모두 같아야 해. Dots 브리지는 `nunchi`가 아니라 Python으로 돌아서 여기 나오지 않아. 4번에서 `ref`로 띄웠고 6번을 통과했으면 돼.
   - **`nunchi service`:** `shasum -a 256 "$ref" "$home/bin/nunchi"`
   - **터미널:** `ref`와 이 홈의 데몬, inbox serve마다 한 줄씩 나와야 해. MCP 클라이언트도 다시 켜.
     ```bash
     shasum -a 256 "$ref"
     lsof -nPt -iTCP:8787,8788 -sTCP:LISTEN "$home/daemon.lock" 2>/dev/null | while read -r pid; do shasum -a 256 "$(ps -ww -o comm= -p "$pid")"; done
     ```
8. `"$ref" --version`이 맞는 버전인지 보고, `"$ref" ask --wait echo "확인"`으로 왕복을 확인해. 출력에 `completed`가 있어야 해.

### 0.3.0(비서끼리 부탁하기)으로 올릴 때
0.2.0 이하에서 올리면(0.3.1이나 0.3.3으로 바로 올려도 같아) 부탁은 모든 비서에서 꺼져 있어. 순서대로 해. 앞 단계가 끝나기 전에는 부탁을 켜지 마.

1. **올리기:** 위 1~4번대로 진행 중인 작업을 끝내고, 원장과 옛 바이너리를 복사하고, 띄운 방식에 맞춰 데몬과 모든 inbox serve를 함께 바꿔. 하나라도 옛 서버로 남으면 그 서버는 누가 부탁했는지 보여 주지 않아.
2. **확인:** 위 6~8번을 띄운 방식에 맞는 쪽으로 확인해(`nunchi service`는 상태와 해시, 터미널은 경로·해시·버전과 serve 응답, 둘 다 버전과 echo 왕복). 모두 통과해야 다음으로 가.
3. **안내문 더하기:** 부탁을 남길 비서의 지시문에 안내문을 더해([pickle-inbox.md](providers/pickle-inbox.md) 6절, [duet.md](providers/duet.md) 5절). Dots와 Muse는 아직 부탁을 남기지 못해.
4. **한 비서만 켜기:** `nunchi web`의 **부탁** 메뉴에서 부탁하는 비서 하나만 켜.
5. **해가 없는 왕복 한 번:** 그 비서에게 아무것도 결제, 발송, 삭제하지 않는 짧은 부탁을 남기게 해. 대시보드에서 누가 누구에게 무엇을 부탁하는지 읽고 전달한 뒤, 부탁한 비서가 답을 읽는지 확인해. 통과하면 다음 비서를 켜.

부탁과 그 글은 전달, 거절, 만료 뒤에도 원장에 남아([#109](https://github.com/Just-Simple0/nunchi/issues/109)). 원장 복사본에도 들어가니 원장과 같게 다뤄.

### 예전 버전으로 되돌리기
0.3.0에서 0.2.0으로 돌아가는 순서야. 0.2.0 바이너리와, **올리기 전에** 만든 원장 복사본이 둘 다 있어야 해. 0.2.0은 스키마 8 원장을 열지 못해. 되돌리면 복사한 뒤의 것은 쓸 수 없어: 새 작업과 답, 기록, 경로 차단, 부탁과 비서별 스위치.

0.3.1과 0.3.3도 스키마 8이라 같은 순서야. 명령에서는 `new_bin`에 지금 쓰는 버전의 바이너리 경로만 넣고, 설명의 0.3.0은 지금 쓰는 버전으로 읽어. 원장 복사본 이름은 0.3.1이나 0.3.3으로 바로 올렸어도 `ledger-before-0.3.0.db`니 `copy=` 줄은 바꾸지 마. 0.3.3에서 0.3.1이나 0.3.0으로, 또는 0.3.1에서 0.3.0으로만 돌아갈 때는 이 순서 말고, 그 버전의 바이너리로 위 설치 4번부터 하면 돼.

**3번부터는 한 단계라도 적힌 대로 되지 않으면 거기서 멈추고 아래 [그만두기](#그만두기)로 가.** 아무것도 새로 켜거나 지우지 마. 0.3.0을 그냥 켜면 옛 복사본을 새 원장으로 올려 버릴 수 있어.

1. **터미널 하나를 준비해.** 아래 블록 세 개를 하나씩 붙여 넣어(한꺼번에 붙이면 글이 잘릴 수 있어). 끝까지 이 터미널을 써. 닫았으면 새 터미널에서 세 블록부터 다시 붙여 넣어.

   먼저 경로 두 개를 네 것으로 바꿔(작은따옴표가 없는 절대 경로).

   ```bash
   cd "${NUNCHI_HOME:-$HOME/.nunchi}" && home=$PWD
   copy=ledger-before-0.3.0.db
   old_bin='<0.2.0 바이너리의 절대 경로>'
   new_bin='<0.3.0 바이너리의 절대 경로>'
   "$old_bin" --version
   "$new_bin" --version
   ```

   `nunchi 0.2.0`과 `nunchi 0.3.0`이 차례로 나와야 해. `$home/bin/nunchi`는 3번에서 지워질 수 있으니 여기에 적지 마.

   원장을 보는 명령이야(포트를 바꿨으면 `8787,8788`도 바꿔). `daemon.lock`을 열어 두고 `lsof`가 찾아낼 때만 믿어.

   ```bash
   in_use() {
     pids=$(sh -c 'echo $$; lsof -nPt -iTCP:8787,8788 -sTCP:LISTEN ledger.db* daemon.lock dots/bridge.lock </dev/null; :' <daemon.lock 2>/dev/null |
       awk 'NR==1{me=$1;next} $1==me{ok=1;next} 1;END{exit !ok}') || { echo "멈춰: 확인하지 못했어"; return 1; }
     [ "$pids" ] || { echo "확인 끝"; return; }
     echo "$pids" | while read -r pid; do ps -ww -o pid=,args= -p "$pid"; done
     echo "멈춰: 아직 떠 있어"; return 1
   }
   look() { sqlite3 "$1" "PRAGMA integrity_check; PRAGMA user_version; SELECT datetime(max(ts_ms)/1000,'unixepoch','localtime') FROM events"; }
   ```

   원장을 옮기는 명령이야. 지우거나 덮어쓰지 않아.

   ```bash
   move_ledger() {
     in_use || return 1
     for file in ledger.db-wal ledger.db-shm ledger.db; do
       if [ -e "$file" ]; then mv -n "$file" "$1/" || return 1; fi
     done
     if [ -e ledger.db ]; then echo "멈춰: 옮기지 못했어"; return 1; fi
     echo "옮겼어: $1"
   }
   put_back() {
     in_use || return 1
     if [ -e ledger-old/ledger.db ] && [ -e ledger.db ]; then
       attempt=$(mktemp -d ledger-attempt-XXXXXX) && move_ledger "$attempt" || return 1
     fi
     for file in ledger.db ledger.db-wal ledger.db-shm; do
       if [ -e "ledger-old/$file" ]; then mv -n "ledger-old/$file" . || return 1; fi
     done
     rmdir ledger-old && echo "제자리에 놓았어"
   }
   ```
2. **되돌려도 되는지 봐.** 데몬이 떠 있을 때 해. 하나라도 걸리면 시작하지 마. 아직 바뀐 게 없으니 그대로 쓰면 돼.
   - `"$new_bin" route list`에 꺼진 경로가 없고, `$home`에 `route-block.*.json`이 없어야 해. 복사한 뒤에 생긴 차단은 복사본에 없어서, 사람의 확인 없이 경로가 열릴 수 있어.
   - `config.toml`에 0.2.0이 모르는 설정이 없어야 해.
   - 마지막으로 `mkdir ledger-old`를 실행해. 이미 있다고 나오면 전에 하던 되돌리기가 남은 거니, 그 안의 원장부터 확인해.
3. **공개 주소를 닫고 모두 꺼.** 사람이 `tailscale funnel status`에 나온 경로를 적어 두고 닫은 다음, 한 번 더 실행해 닫혔는지 봐. 그다음 띄운 방식대로 꺼.
   - **`nunchi service`:** `"$new_bin" service uninstall; echo "종료 코드 $?"`. `0`이 아니면 launchd가 다시 띄울 수 있어. 같은 명령을 다시 실행하고, 그래도 `0`이 아니면 원장을 건드리지 마.
   - **터미널:** 데몬과 모든 serve를 띄운 터미널에서 `Ctrl-C`로 꺼.
4. **아무도 원장을 쓰지 않는지 봐.** `in_use`를 실행해. `확인 끝` 한 줄이면 다 꺼진 거야. `멈춰`면 원장을 건드리지 마. 이 홈에 남은 데몬과 serve가 나와. 원장을 안 여는 `nunchi mcp`와 `web`은 안 나와.
5. **두 원장을 봐.** 각각 무결성, 스키마, 마지막 기록 시각이 나와. **지금 원장의 시각을 적어 둬.** 그만둘 때 필요해.

   ```bash
   echo "지금 원장"; look ledger.db
   echo "복사본"; look "file:$copy?mode=ro&immutable=1"; ls -l "$copy"
   ```

   둘 다 `ok`여야 해. 지금 원장은 `8`, 복사본은 정확히 `7`이어야 하고, 복사본의 시각이 네가 돌아가려는 때여야 해. 0.1.0에서 바로 올리며 만든 복사본은 `7`보다 작아. 그건 0.1.0으로만 열어.
6. **지금 원장을 옮겨.** `move_ledger ledger-old`를 실행해. `옮겼어: ledger-old`가 나와야 해.
7. **꺼진 경로를 다시 봐.** 끄는 사이에 꺼졌을 수 있어. `checked` 한 줄만 나와야 해.

   ```bash
   sqlite3 ledger-old/ledger.db 'SELECT agent, transport FROM routes WHERE enabled = 0' &&
     find . -maxdepth 1 -name 'route-block.*.json' && echo checked
   ```
8. **비서가 이미 처리한 일이 있는지 봐.** 복사할 때 끝나지 않았던 inbox 작업(Pickle, Duet)은 비서에게 다시 넘어갈 수 있어. 이미 처리한 게 있으면, 다시 실행하지 말고 답만 보내라고 비서에게 먼저 말해 둬.
9. **복사본을 제자리에 놓아.** `복원 끝`이 나와야 해.

   ```bash
   (umask 077; [ ! -e ledger.db ] && cp "$copy" ledger.db && chmod 600 ledger.db) && cmp "$copy" ledger.db && echo "복원 끝"
   ```
10. **0.2.0을 켜.** 같은 터미널에서 `ref=$old_bin`을 실행한 다음, 띄우던 방식대로 켜.
    - **`nunchi service`:** `"$ref" service install <비서들>`
    - **터미널:** 각 터미널에서 0.2.0 바이너리의 절대 경로로 `daemon`과 모든 serve를 띄워. `NUNCHI_HOME`을 정해 썼다면 같은 값으로.
11. **0.2.0이 도는지 봐.** 이 터미널에서 위 설치 6~8번을 띄운 방식에 맞게 해. `ref`가 0.2.0이니 해시와 버전도 0.2.0과 비교돼. `"$ref" history`에 예전 기록이 나와야 해.
12. **비서에게 더한 부탁 안내문을 빼.** 0.2.0에는 부탁 주소와 도구가 없어. 예전 지시문과 루틴 문구는 그대로 둬.
13. **공개 주소를 다시 열어(사람이 직접).** 3번에서 적어 둔 경로만 열고 `tailscale funnel status`를 비교해. 명령은 [pickle-inbox.md](providers/pickle-inbox.md) 1절, [duet.md](providers/duet.md) 5절, [dots.md](providers/dots.md) 4절에 있어. 그다음 아무것도 결제, 발송, 삭제하지 않는 일을 하나 맡겨 답이 오는지 봐.
14. **며칠 써 본 뒤 `ledger-old`를 지워.** 그 전까지는 언제든 그만둘 수 있어.

### 그만두기
되돌리기의 3번부터 14번 전까지, 어디서 멈췄든 이 순서로 0.3.0과 최신 기록으로 돌아와. 지우거나 덮어쓰는 단계는 없어. 터미널을 닫았으면 되돌리기 1번의 세 블록부터 다시 붙여 넣어.

1. **공개 주소를 열었으면 다시 닫아.** 사람이 닫고 `tailscale funnel status`로 확인해.
2. **켠 것을 모두 꺼.** 되돌리기 3번과 같아.
   - **`nunchi service`:** `"$new_bin" service uninstall; echo "종료 코드 $?"`. `0`이 나올 때까지 다음으로 가지 마.
   - **터미널:** 띄운 데몬과 모든 serve를 `Ctrl-C`로 꺼.
3. **`in_use`를 실행해.** 되돌리기 4번처럼 `확인 끝` 한 줄만 나와야 해.
4. **`put_back`을 실행해.** `제자리에 놓았어`가 나와야 해. `ledger-old`의 원장을 제자리에 놓고, 되돌리다 생긴 원장은 `ledger-attempt-…` 폴더로 옮겨 둬. 원장을 옮기기 전에 멈췄으면 빈 `ledger-old`만 없애.
5. **최신 원장인지 봐.** `look ledger.db`를 실행해. `ok`, `8`, 그리고 되돌리기 5번에서 적어 둔 시각이 나와야 해(5번 전에 멈췄으면 `ok`와 `8`만 봐). 하나라도 다르면 0.3.0을 켜지 마. 원장은 `ledger-old`나 `ledger-attempt-…`에 그대로 있으니, 폴더마다 `look <폴더>/ledger.db`로 찾아.
6. **0.3.0을 켜.** `ref=$new_bin`을 실행한 다음, 되돌리기 10번처럼 띄우던 방식대로 켜. 터미널이면 이번에는 0.3.0 바이너리의 절대 경로야.
7. **0.3.0이 도는지 봐.** 이 터미널에서 위 설치 6~8번을 해. `"$ref" web`에서 최신 작업과 부탁이 보이는지도 확인해.
8. **부탁 안내문을 뺐으면 다시 더해.** [pickle-inbox.md](providers/pickle-inbox.md) 6절, [duet.md](providers/duet.md) 5절.
9. **공개 주소를 다시 열어(사람이 직접).** 되돌리기 13번과 같아.
10. **`ledger-attempt-…`는 확인한 뒤에 지워.** 그사이 0.2.0에 맡긴 일과 답은 그 안에만 있어.

## 6. 설치한 뒤
| 확인 | 최근 결과 |
|---|---|
| 다시 로그인한 뒤 모든 프로세스가 저절로 뜸(#47) | 2026-12-25: 재부팅 뒤 로그인하자 4개 모두 저절로 시작(`d583755`). `2dde224`에서는 재부팅을 다시 해 보지 않았어. 설치 때 plist는 그대로였어 |
| 쓰는 비서마다 실계정 왕복 한 번 | 2026-12-26 `2dde224`: Muse, Dots, Duet, Pickle 모두 통과. Pickle과 Duet은 예약 작업과 루틴의 문구를 새 글로 바꾼 뒤 확인했고, 둘 다 `notice`와 `task`를 따로 받았다고 답했어. Dots는 활성 구독이 없으면 실패하니, 보내기 전에 `nunchi dots subscriptions`로 확인해 |
| 공개한 경로가 필요한 것뿐인지 사람이 확인(`tailscale funnel status`) | 2026-12-26 `2dde224`: 의도한 8개 경로만 열려 있음 |

## 7. 릴리스 만들기
워크플로(`.github/workflows/release.yml`)는 초안까지만 만들어. 공개는 사람이 해.

첫 릴리스 전에 저장소 설정 두 가지를 준비해. 켜져 있다고 믿지 말고 GitHub의 Settings에서 직접 확인해.
- **Immutable releases:** 공개한 릴리스의 파일과 태그를 나중에 바꾸지 못하게 막아.
- **`v*` 태그 ruleset:** 태그를 옮기거나 지우지 못하게 "Restrict updates"와 "Restrict deletions"를 켜. 예외(bypass)는 두지 마.

1. `Cargo.toml`의 `[workspace.package]` 버전을 올리고 `Cargo.lock`도 맞춰서 PR로 `main`에 병합해. `main`의 CI와 Audit이 통과했는지 봐.
2. 예행연습이 통과했는지 봐. 워크플로, 설치 스크립트, 패키징 스크립트, `about.toml`, `deny.toml`, `Cargo.toml`, `Cargo.lock`을 고친 PR에서는 Release가 저절로 돌아. 버전을 올린 PR도 여기에 들어가. 그 뒤에 Rust 코드가 더 병합됐으면 Actions의 Release에서 "Run workflow"로 `main`을 골라 한 번 더 돌려. 둘 다 같은 방법으로 두 파일을 만들어 실행해 보고, 릴리스와 출처 증명은 만들지 않아. `no Rosetta` 경고가 나오면 x86_64 파일은 실행해 보지 못한 거야. 태그로 돌 때는 경고로 넘어가지 않고 멈춰.
3. 릴리스할 커밋을 적어 두고 그 커밋에 태그를 달아 올려. 태그가 버전과 다르거나 커밋이 `main`에 없으면 멈춰. `v0.1.0`은 실제 버전으로 바꾸고, `echo`가 보여 준 커밋은 4번에서 쓰니 적어 둬.

   ```bash
   git fetch origin
   commit=$(git rev-parse origin/main)
   echo "$commit"
   git tag v0.1.0 "$commit"
   git push origin v0.1.0
   ```
4. 워크플로가 끝나면 초안을 새 폴더에 받아 확인해. `gh auth login`으로 로그인돼 있어야 해. 파일은 압축 파일 2개와 `SHA256SUMS`야. 태그가 아직 3번에서 적어 둔 커밋을 가리키는지도 봐. 하나라도 다르면 공개하지 마.

   ```bash
   commit=<3번에서 적어 둔 커밋>
   cd "$(mktemp -d)"
   [ "$(git ls-remote https://github.com/Just-Simple0/nunchi refs/tags/v0.1.0 | cut -f1)" = "$commit" ] && echo "태그 그대로" || echo "태그가 달라. 멈춰"
   gh release download v0.1.0 --repo Just-Simple0/nunchi
   shasum -a 256 -c SHA256SUMS
   for f in *.tar.gz SHA256SUMS; do
     gh attestation verify "$f" --repo Just-Simple0/nunchi \
       --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
       --source-ref refs/tags/v0.1.0 --source-digest "$commit"
   done
   tar -xzf nunchi-aarch64-apple-darwin.tar.gz
   nunchi-aarch64-apple-darwin/nunchi --version
   tar -xzf nunchi-x86_64-apple-darwin.tar.gz
   arch -x86_64 nunchi-x86_64-apple-darwin/nunchi --version
   ```
   마지막 줄은 Rosetta가 있는 Mac에서만 돼.
   압축 파일에는 `nunchi`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `LICENSES-CRATES.txt`, `LICENSES-RUST-STD.html`이 있어야 해.
5. 초안의 `TODO: release notes`를 실제 내용으로 바꾸고, GitHub에서 "Publish release"를 눌러. 최신 버전으로 표시해야 설치 스크립트가 받아 가. `0.2.0-rc.1` 같은 시험판은 pre-release로 표시되고, `NUNCHI_VERSION`을 적은 사람만 받아.
6. 공개한 뒤 실제 주소로 설치해 봐. 쓰던 파일을 건드리지 않게 임시 폴더에 넣고, 셸 시작 파일도 고치지 않게 해.

   ```bash
   curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_INSTALL_DIR="$(mktemp -d)" NUNCHI_NO_MODIFY_PATH=1 sh
   ```

- **중간에 실패했을 때:** 같은 태그의 릴리스나 초안이 있으면 덮어쓰지 않고 멈춰. 초안만 있으면 GitHub에서 그 초안을 지우고 실패한 작업을 다시 실행해. 이미 공개했다면 고치지 말고 새 버전을 내.
- **태그를 올린 뒤 코드를 고쳐야 할 때:** 태그를 옮기거나 지우고 다시 달지 마. 초안이 있으면 지우고, 고친 코드와 함께 버전을 올려서 1번부터 다시 해. 쓰지 않은 태그는 그대로 둬.
- **라이선스 원문이 없다고 멈출 때:** 이름이 나온 크레이트의 라이선스를 읽고 `about.toml`에 파일 위치와 체크섬을 적어. 허용하는 라이선스 목록은 `deny.toml` 하나야.
- **설치 스크립트를 고칠 때:** `scripts/test-install.sh`를 실행해. `main`에 병합하는 순간 모두가 새 스크립트를 받아.

2026-12-26 `v0.1.0`(`61edf66`): 초안의 해시, 출처 증명, 두 압축 파일의 내용물을 확인했고 두 바이너리로 echo 왕복을 했어(Intel용은 Rosetta에서). 공개한 뒤 실제 주소로 설치해 echo 왕복과 재설치를 확인했어. 실제 Intel Mac에서는 확인하지 못했어.

2026-12-28 `v0.2.0`(`2bdb1f1`): 공개한 두 압축 파일의 체크섬, 출처 증명, 내용물을 확인했고 두 바이너리로 echo 왕복을 했어(Intel용은 Rosetta에서, 2026-12-29에 확인). v0.1.0에서 업데이트해도 기록이 남는 것과, 백업한 원장으로 v0.1.0에 되돌아가는 것도 확인했어. 공개한 뒤 실제 주소로 설치, 업데이트, 삭제를 확인했어. 2026-12-29에는 공개한 파일로 운영 홈을 업데이트해 프로세스 4개의 응답, 파일 해시, echo 왕복을 확인했어. 실제 Intel Mac에서의 실행과 운영 홈의 새 빌드로 하는 실계정 왕복은 확인하지 못했어.

## 사람이 직접 하는 일
릴리스 초안 공개. 경로 다시 켜기(`nunchi route enable <비서>`), `nunchi service uninstall`(포트가 풀리니 Funnel 경로를 먼저 닫아), Funnel 열고 닫기, 운영 키 교체, 승인 답변.
