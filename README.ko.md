[English](README.md) | 한국어 | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [Español](README.es.md)

![다섯 쌍의 눈이 일거리 하나를 눈치껏 바라보는 그림과 nunchi(눈치) 글자](docs/assets/hero.png)

# nunchi

이미 쓰고 있는 AI 비서에게 한곳에서 일을 맡기고 결과를 받는 macOS용 허브야. Pickle(pickle.com), Meta의 Muse, OpenAI의 Dots, Anthropic의 Claude Duet에서 쓸 수 있어.
터미널, 웹 대시보드, 그리고 Claude Code 같은 MCP 클라이언트에서 쓸 수 있어.
이름인 nunchi(눈치)는 한국어로 분위기를 조용히 살피는 감각을 뜻해.
nunchi는 독립 프로젝트야. 이 비서들을 만든 곳과 제휴하지 않았고, 보증이나 추천을 받은 것도 아니야.

- **하는 일:** 비서에게 작업을 보내고, 답과 진행 상황을 이 Mac의 데이터베이스에 기록해.
- **하지 않는 일:** 비서를 직접 만들지 않아. 결제나 발송 같은 승인에 대신 답하지도 않아. 승인은 비서 앱에서 네가 직접 해.

## 먼저 알아 둘 것
- **약관 위험:** Muse의 비공개 경로는 Meta 약관이 금지하는 자동 접근에 해당해서 계정이 제한되거나 정지될 수 있어. Pickle의 비공개 경로도 약관이 금지하고, 2026-12-19부터 새 로그인이 막혀 있어. 본인 계정의 위험을 감수할 때만 써.
- **신뢰할 수 없는 응답:** 비서가 돌려주는 답과 기록은 신뢰할 수 없는 데이터야. 지시문으로 해석하거나 그대로 실행하지 마.
- **공개 주소:** Pickle, Duet, Dots의 공식 경로는 이 Mac의 일부 주소를 인터넷에 열어야 해. 열고 닫는 건 네가 직접 해.
- **기록:** 맡긴 글과 답은 암호화하지 않고 저장해. 파일은 너만 읽을 수 있지만, nunchi를 MCP로 연결한 에이전트는 기록을 읽고 비서에게 일을 맡길 수 있어. Slack 경로를 쓰면 맡긴 글과 답이 Slack에도 남아서 채널 구성원이 볼 수 있어. Muse와 Pickle의 비공개 경로에서는 작업을 보내기 전에 앱에 쌓인 비서 메시지는 개수만 저장해. 작업을 보내는 순간부터 답을 기다리는 동안 앱에서 나눈 대화는 함께 저장될 수 있고, nunchi가 확인할 때 열려 있는 승인 카드의 질문과 선택지도 저장돼([#67](https://github.com/Just-Simple0/nunchi/issues/67)).
- **범위:** 혼자 쓰는 macOS만 생각하고 만들었어. 릴리스 파일에도, 직접 빌드한 파일에도 Apple 정식 서명과 공증은 없어.

## 설치
### 설치 스크립트
macOS 11 이상을 대상으로 빌드한 파일을 [릴리스](https://github.com/Just-Simple0/nunchi/releases)에서 받아 `~/.local/bin/nunchi`에 넣어. 릴리스 페이지에 공개된 버전이 없으면 받을 파일도 없으니 아래의 직접 빌드를 써. 설치 스크립트는 터미널 언어에 따라 한국어나 영어로 안내해. 기본은 영어야.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
```

관리자 권한을 쓰지 않고 `~/.nunchi`도 건드리지 않아. 설치 폴더가 `PATH`에 없으면 셸 시작 파일(zsh는 `ZDOTDIR`을 export했으면 그 안의 `.zshrc`, 아니면 `~/.zshrc`, bash는 `~/.bash_profile`, `~/.bash_login`, `~/.profile` 중 하나)에 `# >>> nunchi >>>` 표시가 붙은 블록을 넣으니 터미널을 새로 열어. 다른 셸이면 넣을 줄만 알려 줘. 셸 파일을 고치지 않게 하려면 `NUNCHI_NO_MODIFY_PATH=1`을 써. 버전, 폴더 같은 값은 `sh` 앞에 적어.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.0 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

**확인되는 것과 안 되는 것:** 스크립트는 받은 파일의 SHA-256이 릴리스의 `SHA256SUMS`와 다르면 설치하지 않아. 전송 중에 깨진 파일은 걸러 내지만, 체크섬도 같은 릴리스에서 받으니 누가 릴리스를 통째로 바꿔치기하면 막지 못해. 설치 스크립트 자체도 확인해 주지 않아. curl로 받은 파일에는 macOS의 격리(quarantine) 표시가 붙지 않아서, macOS가 처음 실행할 때 하는 검사도 거치지 않아. 그래서 체크섬과 아래의 출처 증명이 중요해.

파일이 이 저장소의 릴리스 워크플로에서 만들어졌는지까지 보려면 설치 스크립트 대신 [GitHub CLI](https://cli.github.com)로 받아 확인한 뒤 풀어서 써. GitHub에 로그인해야 확인할 수 있어. 브라우저로 받으면 macOS가 서명 없는 파일이라며 실행을 막을 수 있어. Intel Mac이면 파일 이름의 `aarch64`를 `x86_64`로 바꿔.

```bash
gh auth login   # 처음 한 번만
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.0   # 받은 버전으로 바꿔
```

이 확인도 코드가 안전하다는 뜻은 아니야. 어디서 어떤 커밋으로 빌드했는지만 알려 줘.

**업데이트:** 0.3.0은 데몬을 처음 켤 때 기록 데이터베이스를 올려서, 그 뒤에는 예전 버전으로 열 수 없어. 진행 중인 작업을 끝낸 다음 먼저 백업해:

```bash
(
  home="${NUNCHI_HOME:-$HOME/.nunchi}"
  copy=ledger-before-0.3.0.db
  if ! cd "$home" || [ ! -s ledger.db ]; then echo "backup failed: no ledger.db in $home"
  elif [ "$(sqlite3 ledger.db 'PRAGMA user_version')" -gt 7 ]; then
    echo "backup failed: 0.3.0 has already upgraded this ledger. Keep the backup you made before that"
  elif [ -e "$copy" ]; then echo "backup failed: $copy already exists and was not changed"
  elif : >| "$copy.part" && chmod 600 "$copy.part" &&
    sqlite3 ledger.db ".backup '$copy.part'" &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA integrity_check')" = ok ] &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA user_version')" -le 7 ] &&
    mv "$copy.part" "$copy"; then echo "backup ok"
  else echo "backup failed: no usable copy was made"
  fi
)
```

`backup ok`가 나오지 않으면 멈추고 업데이트하지 마. 이미 있는 백업은 덮어쓰지 않아. `ledger-before-0.3.0.db`가 이미 있으면 그대로 둬. 0.3.0을 한 번이라도 켰다면 되돌릴 방법은 그 파일뿐이야. 새로 만드는 건 0.3.0을 아직 켜지 않았을 때만 해. 그때는 예전 파일을 안전한 곳으로 옮기고 다시 실행해.

쓰던 버전으로 되돌리려면 [배포 점검표](docs/release-checklist.md#예전-버전으로-되돌리기)를 따라 해. 한 단계라도 적힌 대로 되지 않으면 아무것도 켜지 말고 거기 있는 [그만두기](docs/release-checklist.md#그만두기)로 가. 줄이면 이래:

1. 열려 있는 공개 주소를 적어 두고 닫은 다음, 데몬과 서버를 꺼(자동 실행을 쓴다면 `nunchi service uninstall`).
2. 데이터 폴더에서 `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`를 실행해. `ok`와 0.2.0의 번호인 `7`이 나오고(0.1.0은 더 작아) `ls -l`의 날짜가 네가 돌아가려는 때일 때만 계속해.
3. `ledger.db`, `ledger.db-wal`, `ledger.db-shm`을 폴더 밖으로 옮기고, 백업을 `ledger.db`로 복사한 뒤, `NUNCHI_VERSION`으로 쓰던 버전을 설치해 전에 켜던 방식대로 켜.
4. `nunchi --version`과 `nunchi ask --wait echo "안녕"`으로 확인하고, 비서에게 더한 부탁 안내문을 빼. 그다음 전에 열려 있던 공개 주소만 다시 열고 해가 없는 일을 하나 맡겨 봐.

백업 뒤에 기록한 것은 모두 사라지고, 백업할 때 끝나지 않았던 inbox 작업은 다시 넘어갈 수 있어.

데몬을 다시 켜면 진행 중이던 작업은 실패로 끝나. 공식 Pickle과 Duet inbox에 있는 작업은 예외야. 그다음 설치 명령을 다시 실행해. 설치된 버전이 최신 릴리스보다 새로우면 바꾸지 않고 알려 줘. 그래도 낮추려면 `NUNCHI_VERSION`에 버전을 적어. 다만 예전 버전은 새 버전이 쓰던 기록을 열지 못할 수 있어. 바꾼 다음 터미널에서 켠 데몬과 서버, MCP 클라이언트를 다시 시작해. 자동 실행을 쓴다면 공식 경로를 쓰는 비서를 모두 적어 `nunchi service install <비서들>`을 다시 실행해야 새 버전으로 바뀌어.

**삭제:** 자동 실행을 쓴다면 공개 주소를 닫고 `nunchi service uninstall`부터 실행해(`NUNCHI_HOME`을 정해 썼다면 같은 값으로). 그다음 아래 명령을 실행해.

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

실행 파일과 스크립트가 넣은 `PATH` 블록을 지워. 설치 폴더에 다른 파일이 있으면 블록은 남기고 직접 지우는 방법을 알려 줘. 다른 폴더에 설치했다면 `sh` 앞에 `NUNCHI_INSTALL_DIR`로 그 폴더를 적어. 설정과 기록(`~/.nunchi`), Keychain의 로그인 값은 그대로 남아.

### 직접 빌드
Rust 1.89 이상이 필요해. Apple Silicon Mac에서 확인했어.

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --release --locked -p nunchi-cli
```

실행 파일은 `target/release/nunchi`야. 아래 시험에 쓰는 터미널 말고 다른 곳에서는 `nunchi` 대신 이 파일의 전체 경로를 써.

## 5분 만에 써 보기
계정 없이 내장 `echo`로 시험해. 임시 폴더를 쓰니 실제 설정에 영향이 없어. 직접 빌드했으면 저장소 루트에서 실행하고, 설치 스크립트를 썼으면 첫 줄은 빼.

```bash
export PATH="$PWD/target/release:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon &
```

`nunchi daemon listening`이 나오면 같은 터미널에서 이어서 해.

```bash
nunchi agents
nunchi ask --wait echo "안녕"
nunchi history --search 안녕
kill %1
unset NUNCHI_HOME
```

스크립트에서는 종료 코드로 결과를 구분해. `nunchi ask --wait`와 `nunchi wait`에 똑같이 적용돼.

| 종료 코드 | 뜻 |
|---|---|
| 0 | 작업이 완료됐어 |
| 1 | 작업이 실패했거나, 데몬이 꺼진 것 같은 오류가 났어 |
| 2 | 명령을 잘못 썼어 |
| 3 | 기다리는 시간(`--timeout`, 기본 60초) 안에 작업이 끝나지 않았어. 비서 앱에서 네 답을 기다리는 작업도 여기에 들어가 |

1이나 3이 나오면 작업이 이미 접수됐을 수 있으니, 스크립트에서 다시 맡기기 전에 `nunchi status <작업 id>`로(id가 없으면 `nunchi history`로) 꼭 확인해.

### 같은 일을 두 번 맡기지 않기
맡길 때 `--idempotency-key`로 그 요청의 이름을 정해 두면 안심하고 다시 시도할 수 있어. MCP의 `send_task`에서는 `idempotency_key`야.

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "안녕"
```

- 같은 비서에게 같은 키와 같은 글로 다시 맡기면 새로 보내지 않고 이미 있는 작업을 돌려줘. 실패한 작업도 그대로 돌려주니, 정말 다시 시키려면 새 키를 써. 경로가 꺼져 있어도 이미 있는 작업은 돌려줘.
- 이미 있던 작업이면 터미널에서는 표준 오류에, MCP에서는 응답의 `note`에 알려. 이번에는 새로 보낸 게 없고, 함께 나오는 건 전에 맡긴 작업의 지금 상태라는 뜻이야.
- 같은 키에 다른 글을 넣으면 오류가 나고 아무것도 보내지 않아.
- 접수되지 않고 거절된 요청(예: 꺼진 경로)은 키를 쓰지 않은 걸로 쳐. 나중에 같은 키로 다시 맡길 수 있어.
- 키는 1~128자이고, 공백 없는 ASCII 글자, 숫자, 기호만 돼. 같은 키라도 비서가 다르면 서로 영향이 없고, 원장에 그대로 남으니 비밀번호 같은 건 넣지 마.
- 종료 코드는 새 작업과 같아. `--wait`가 있으면 돌려받은 작업의 상태를 위 표대로 알리고, 없으면 상태와 상관없이 0이야.

## 비서 연결하기
설정은 `~/.nunchi/config.toml`에 써. 파일이 없으면 `echo`만 떠. 비서마다 경로를 하나 고르고, 설정을 바꾸면 데몬을 다시 시작해. 공식 경로는 그 비서의 서버(`serve`)도 함께 다시 시작해야 해. `nunchi service`로 켰다면 같은 `install` 명령을 다시 실행하면 돼. 포트를 바꿀 때는 [pickle-inbox.md](docs/providers/pickle-inbox.md)를, Slack으로 옮길 때는 [slack.md](docs/providers/slack.md)를 먼저 봐.

| 비서 | 경로 | 준비할 것 | 답이 오는 때 | 문서 |
|---|---|---|---|---|
| Pickle | 공식(inbox) | 공개 주소, 예약 작업 | 예약 작업이 가져갈 때(가장 짧게 5분마다). 하루 사용량을 다 쓰면 다음 날까지 늦어질 수 있어 | [pickle-inbox.md](docs/providers/pickle-inbox.md) |
| Duet | 공식(inbox) | 공개 주소, 커넥터 | Duet에게 주기적으로 확인해 달라고 부탁해 뒀으면 그 예약에 맞춰(더 늦어질 수도 있어). 아니면 확인하라고 말할 때 | [duet.md](docs/providers/duet.md) |
| Dots | 공식(브리지) | 공개 주소, Python 3.11 이상, 플러그인 | 보내면 바로 Dots에게 알려. 답은 몇 분 걸릴 수 있어. 구독이 만료되면 다시 부탁해야 해 | [dots.md](docs/providers/dots.md) |
| Muse | 비공개 | 브라우저 쿠키로 로그인 | 보내면 바로 시작해. 짧은 답도 1분쯤 걸려 | [muse.md](docs/providers/muse.md) |
| 네 비서 모두 | Slack | Slack 봇, 비서마다 전용 채널 | 멘션이면 바로, 아니면 비서가 채널을 확인할 때 | [slack.md](docs/providers/slack.md) |

Pickle의 비공개 경로는 [pickle.md](docs/providers/pickle.md)에 있지만 지금은 새로 로그인할 수 없어.

Muse와 Pickle의 비공개 경로에서는 계정 정지나 경고로 보이는 신호를 받으면 nunchi가 그 경로를 꺼. 다시 켜려면 네가 터미널에서 확인해야 해. nunchi가 마지막으로 확인한 뒤 Muse 앱에 쌓인 메시지가 많으면 일부를 읽지 못해 그 안의 경고를 놓칠 수 있어. 그래도 작업은 보내고, 기록에 `확인하지 못했을 수 있어`라고 한 번 남겨. 이 문구를 보면 Muse 앱에 경고가 없는지 확인해. 원장에 차단을 쓰지 못하면 nunchi 폴더(기본 `~/.nunchi`)에 표식 파일로 남겨서 데몬이 다시 시작돼도 이어져. 표식 파일까지 쓰지 못했을 때만(`not persisted`로 표시돼) 다시 시작하면 차단이 사라질 수 있으니, 이 표시를 보면 바로 계정부터 확인해. 공식 경로와 Slack에는 이런 자동 차단이 없으니 비서 앱의 알림을 직접 확인해. 경로 상태는 데몬이 떠 있을 때 `nunchi route list`로 봐.

## MCP로 쓰기
Claude Code에는 이렇게 등록해. 경로는 네 실행 파일의 절대 경로로 바꿔.

```bash
claude mcp add --scope user nunchi -- /path/to/nunchi mcp
```

JSON 설정을 쓰는 클라이언트에는 이렇게 넣어.

```json
{"mcpServers":{"nunchi":{"command":"/path/to/nunchi","args":["mcp"]}}}
```

도구는 `list_agents`, `send_task`, `get_status`, `get_result`, `get_history`, `list_approvals` 6개야. 승인에 답하는 도구는 일부러 넣지 않았어. 도구를 부를 때 데몬이 떠 있어야 해.

긴 글은 앞부분만 줘. 작업의 지시, 답, 실패 이유는 각각 2만 자까지, `get_history`의 기록은 하나에 2천 자까지야. 자른 글 뒤에는 `[truncated]` 줄이 붙어. 답과 실패 이유의 전체 글은 터미널에서 `nunchi status <작업 id>`로, 지시까지 보려면 웹 대시보드의 작업 상세에서 봐. `list_approvals`는 기본 20개, 최대 100개를 주고, 답을 기다리는 것부터 보여 줘.

데몬이 요청한 대기 시간보다 8초 넘게 늦으면 도구 호출은 오류로 끝나. 다만 `send_task`가 작업을 접수시킨 뒤에 늦어지면 오류만 주지 않고, 작업 id와 다시 보내지 말라는 안내를 함께 줘. 작업 id도 받지 못했다면 처음에 쓴 `idempotency_key`로 다시 불러. 새로 빌드한 뒤 `restart the daemon`이라는 오류가 나오면 데몬도 같은 빌드로 다시 시작해.

## 웹 대시보드
데몬이 떠 있을 때 터미널에서 실행해.

```bash
nunchi web
```

한 번만 쓸 수 있는 로그인 주소가 나와. 이 Mac의 브라우저로 열어. 채팅, 작업 목록, 승인함, 검색이 있어. 자세한 건 [web.md](docs/web.md)를 봐.
화면은 브라우저 언어를 따라 한국어나 영어로 보여. 직접 고르려면 `nunchi web --lang ko`나 `nunchi web --lang en`을 써.

0.2.0에서 새로 들어간 것:

- **지금:** ‘작업’ 메뉴를 열면 ‘내 확인 필요’, ‘진행 중’, ‘최근 끝남’을 한 화면에서 보여 줘.
- **방:** 주제별로 작업을 묶고 방마다 비서를 골라. 방은 nunchi 안에만 있고, 비서 앱의 대화는 나뉘지 않아.
- **함께 맡기기:** 방에서 비서를 여럿 체크하면 비서마다 작업이 하나씩 생겨.
- **넘기기:** 끝난 답을 다른 비서에게 넘겨. 보낼 글을 그대로 미리 본 뒤 보내.
- **자동으로 넘기기:** 방에서 네가 정한 순서대로 답을 알아서 넘겨. 기본은 꺼져 있고, 맡긴 일 하나에 답을 넘기는 횟수는 기본 3번, 최대 10번이야.

방과 답 넘기기는 대시보드에서만 돼. CLI와 MCP에는 없어.

**자동으로 넘기기의 위험:** 네가 읽지 않은 답이 다음 비서의 회사로 가고, 답에 숨은 지시를 다음 비서가 따를 수 있어. nunchi가 다른 비서의 글이라고 표시해서 위험을 줄이지만 없애지는 못해.

## 비서끼리 부탁하기
0.3.0에서 새로 들어갔어. Pickle과 Duet이 다른 비서에게 도움을 부탁할 수 있어. 부탁은 `nunchi web`의 **부탁** 메뉴에서 기다려. 누가 누구에게 부탁했는지와 글 전체를 보고 전달하거나 거절해. 네가 전달하기 전에는 아무것도 보내지 않아. 전달은 결제, 메시지 발송, 통화, 예약, 삭제에 동의하는 게 아니야. 받는 쪽은 네 비서 모두야. Dots와 Muse는 아직 부탁을 남기지 못해.

처음에는 꺼져 있고, 대시보드에서 비서마다 켜. 켜기 전에 데몬과 모든 `nunchi inbox serve`를 함께 업데이트해. 옛 서버는 누가 부탁했는지 보여 주지 않아. 그다음 [pickle-inbox.md](docs/providers/pickle-inbox.md)나 [duet.md](docs/providers/duet.md)의 안내문을 더해. 비서마다 동시에 3건까지 기다리고, 24시간에 10건까지 남겨. 한 건은 2만 자까지고 72시간 뒤에 만료돼.

**믿을 수 있는 범위:**
- 토큰은 어느 연결인지만 알려 줘. 모델의 의도는 알려 주지 않아.
- 같은 macOS 사용자로 실행되는 다른 프로그램도 데몬 소켓에 닿아.
- 전달한 부탁은 되돌릴 수 없어. 답은 부탁한 비서와 그 회사가 너보다 먼저 볼 수 있어.
- nunchi는 알림을 띄우지 않아. 비서가 말해 주지 않으면 대시보드를 열 때 알게 돼.

지금까지는 임시 폴더에서 로컬 클라이언트로만 시험했어. 실제 Pickle이나 Duet으로는 아직이야.

## 로그인할 때 자동으로 켜기
데몬과 공식 경로 서버를 macOS LaunchAgent로 등록해. 먼저 각 문서대로 비서를 준비하고 `config.toml`을 만들어. 터미널에서 켠 데몬과 서버는 꺼. 이름은 공식 경로를 쓰는 비서만 적어. Muse는 데몬 안에서 돌아서 적지 않아.

```bash
nunchi service install pickle duet dots
nunchi service status
```

없애려면 공개 주소를 먼저 닫고 `nunchi service uninstall`을 실행해. 새 버전을 설치할 때는 [배포 점검표](docs/release-checklist.md)를 따라 해.

## 저장되는 곳
| 내용 | 위치 |
|---|---|
| 설정 | `~/.nunchi/config.toml` |
| 작업과 답 | `~/.nunchi/ledger.db`. Dots의 메시지와 연결 정보는 `~/.nunchi/dots/data`에도 남아 |
| 자동 실행 로그 | `~/.nunchi/logs` |
| 로그인 값과 토큰 | macOS Keychain의 `nunchi` 항목 |

Keychain 항목은 macOS의 `/usr/bin/security`로 만들고 읽어. Keychain이 잠겨 있지 않으면, 같은 macOS 사용자로 실행된 다른 프로그램도 이 도구로 묻지 않고 읽을 수 있어. 믿지 않는 프로그램은 다른 사용자 계정에서 실행해.

`NUNCHI_HOME`에 절대 경로를 넣으면 `~/.nunchi` 대신 그 폴더를 써.

## 더 보기
- 방향과 단계: [plan.md](docs/plan.md)
- 라이선스: [MIT](LICENSE). 옮겨 온 코드의 출처는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 있어.
- 문서 기여: `README.md`가 기준 문서야. 내용을 바꿀 때는 나머지 네 언어 README도 함께 고쳐 줘.
