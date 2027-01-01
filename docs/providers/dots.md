# Dots 어댑터 설계 (P4)

상태: **연동 완료(2026-12-22, 운영 홈 CLI·MCP 실계정 왕복)** · 설계 사용자 확인 2026-12-22
근거: dots-bridge `v0.6.0` (`46010a7`, 2026-10-22, MIT) `README.md`·`docs/reference.md`·`src/dots_bridge/{config,auth,app,mcp,bridge}.py`,
OpenAI MCP Events 문서(https://developers.openai.com/plugins/build/mcp-events).

> **약관 위험 (낮음):** 이 경로는 OpenAI가 공개한 기능(ChatGPT 플러그인의 커스텀 MCP 서버, OAuth, MCP Events)만 써.
> Pickle·Muse처럼 비공개 API를 다시 구현하지 않아. dots-bridge 자체는 비공식 프로젝트(OpenAI와 무관)야.
> MCP Events는 대상 대화·dots에서만 쓸 수 있고, 워크스페이스의 플러그인·이벤트 작업 정책을 따라(문서 "Before you start").
> 내 계정에서 쓸 수 있는지는 1단계 스파이크에서 확인해.

## 0. 결정 (2026-12-22, 사용자 확인)
1. **사이드카 실행 방식:** (A)로 정했어.
   - (A) `nunchi dots serve`: 사람이 별도 터미널에서 띄워. Keychain의 키를 자식 환경 변수로만 넘기고 가상환경의 Python으로 내장 `serve.py` 실행기를 실행해.
   - (B) 데몬이 사이드카를 자식 프로세스로 띄우고 감시해. 데몬 안에 Python 수명주기 관리가 들어와서 장애 격리가 약해져.
   - 상시 실행이 필요하면 `nunchi service install dots`로 같은 `serve`를 LaunchAgent로 띄워(4절). 감시는 데몬이 아니라 launchd가 해.
2. **공개 주소:** Funnel `443` 하나를 경로로 나눠 Pickle inbox와 같이 써(2026-12-22 스파이크 뒤 사용자 확인).
   - 처음 정한 `:8443`은 스파이크에서 안 됐어. ChatGPT 등록 탐색이 "OAuth 설정을 찾지 못했습니다"로 끝나고 브리지에 요청이 한 건도 오지 않았어. 443으로 옮기자 바로 탐색됐어.
   - Tailscale 기기의 공개 이름은 하나(`<기기>.<tailnet>.ts.net`)라서 두 서비스가 443을 나눠 써야 해.
     경로가 겹치지 않아: inbox는 `/v1/*`, 브리지는 `/.well-known/*`·`/authorize`·`/token`·`/consent`·`/revoke`·`/mcp`·`/health`·`/api/*`야.
   - Pickle inbox를 쓰면 `/v1`은 inbox(`127.0.0.1:8787/v1`)로 보내고, 브리지는 ChatGPT가 쓰는 경로만 공개해(5번). 루트 `/`는 어디에도 연결하지 않아.
     443을 브리지에 통째로 주면 피클 `check.sh`의 `/v1/inbox/count` 요청과 그 Bearer 토큰이 브리지로 가(스파이크에서 실제로 봤어).
3. **dot이 먼저 보내는 메시지(`send_to_app`, push):** 이번 범위에서 빼.
   원장에는 작업 없이 들어오는 메시지를 담을 자리가 없어. 후속 이슈로 남겨.
4. **순서:** 스파이크(8절 1단계)를 먼저 하고, 통과하면 구현해.
5. **데몬과 브리지는 Unix 소켓으로만 이야기해**(2026-12-22 민감 리뷰 뒤 사용자 확인).
   - 문제: 루프백 TCP는 상대를 인증하지 않아. 브리지가 꺼진 사이 다른 프로세스(다른 사용자 포함)가 8765를 잡으면 데몬이 `api_key`와 작업 본문을 그쪽에 보내.
   - 해결: 브리지를 TCP `127.0.0.1:<bridge_port>`(Funnel용)와 `$NUNCHI_HOME/dots/bridge.sock`(0600, 0700 디렉터리 안) 두 곳에서 한 서버로 띄워.
     데몬은 Unix 소켓으로만 `api_key`를 보내. 소켓 파일은 같은 사용자만 만들 수 있어서 포트 선점으로 키가 새지 않아.
     uvicorn 0.58(고정 커밋의 의존성)의 `Server.run(sockets=[tcp, unix])`로 둘을 함께 서빙하는 것을 확인했어.
   - Funnel은 브리지의 `/.well-known`·`/authorize`·`/token`·`/revoke`·`/consent`·`/mcp`만 공개해. `/api/*`와 `/health`는 바깥에서 안 보여.
   - 터미널과 launchd 모두 TCP에서는 위 여섯 경로와 그 하위 경로, 상태 확인용 `/health`만 받아. 나머지는 앱에 넘기지 않고 404로 답해.
     TCP 연결은 64개까지야. 첫 요청은 연결할 때부터, 다음 요청은 이전 응답을 전송 큐에 넣고 다음 요청을 읽을 수 있을 때부터 헤더와 본문을 합쳐 15초 안에 다 받아야 해.
     기한이 지나면 수신을 멈추되 이미 큐에 넣은 응답은 마저 보내. 요청을 다 받은 뒤 응답을 만드는 시간에는 이 기한을 적용하지 않아.
     다만 클라이언트가 읽지 않아 서버의 전송 버퍼가 60초 동안 한 번도 비지 않으면 연결을 강제로 끊어. 이때는 남은 응답이 잘릴 수 있어.
     TCP가 가득 차면 `service status`의 상태 확인도 실패할 수 있어. 데몬의 Unix 소켓에는 이 제한이 없고 `/api/*`를 포함한 모든 경로를 쓸 수 있어.
   - **남는 위험:** Funnel은 로컬 TCP 포트를 열고 있는 프로세스를 인증하지 않아. 다른 프로세스가 포트를 잡으면 동의 요청을 받을 수 있어.
     단일 사용자 Mac에서만 이 위험을 감수해. 의심되면 3절의 `owner_key` 유출 절차를 따라.
     - `nunchi service`로 띄우면 launchd가 포트를 계속 잡고 있어서 브리지가 죽거나 다시 시작하는 동안에는 뺏기지 않아.
       남은 틈은 로그인 직후 launchd가 포트를 잡기 전의 짧은 시간과, `uninstall`로 포트가 풀린 뒤야. `uninstall` 전에는 꼭 Funnel을 먼저 닫아.
       Mac이 잠든 동안에는 아무 요청도 받지 못해.
     - 터미널에서 띄웠다면 포트가 지켜지지 않아. serve를 멈출 때마다 `tailscale funnel reset`을 실행하고(inbox 공개도 꺼져),
       재부팅 뒤에는 `nunchi dots serve`부터 띄운 다음 Funnel을 다시 열어.
6. **부탁하기(0.3.0):** Dots는 사용자가 전달한 부탁을 받을 수 있어. 남길 수는 없어. 지금 남길 수 있는 건 inbox를 쓰는 Pickle과 Duet뿐이야(`pickle-inbox.md` 4절).
   Dots가 부탁을 남기는 길은 0.4.0에서 만들 계획이야. 아직 설계하지 않았어.

## 1. 구조
```
nunchi daemon ─(HTTP over Unix 소켓 $NUNCHI_HOME/dots/bridge.sock, Bearer api_key)─▶ dots-bridge (Python 사이드카)
                                                          │  ▲
                        MCP Events 웹훅(HTTPS, 서명) ──────┘  │ MCP 도구 호출(OAuth)
                                                          ▼  │
                                                       OpenAI dot
ChatGPT ─▶ Tailscale Funnel https://<기기>.<tailnet>.ts.net (443) ─┬─ /v1 ─▶ 127.0.0.1:8787/v1 (Pickle inbox를 쓸 때만)
                                                           └─ /.well-known, /authorize, /token, /revoke, /consent, /mcp
                                                                ─▶ 127.0.0.1:8765 (dots-bridge TCP)
```
- dot은 nunchi를 직접 보지 않아. dot에게 dots-bridge는 ChatGPT 플러그인(커스텀 MCP 서버)이야.
- 요청: nunchi → `POST /api/messages` → 브리지가 `app.message.created` 이벤트를 dot의 웹훅으로 보내.
- 응답: dot이 `report_progress`(진행)와 `reply_to_app`(최종 답) 도구를 불러. 브리지가 SQLite에 저장하고, 어댑터가 가져가.
  nunchi 원장의 [진행 기록 한도](../plan.md#진행-기록-한도)를 넘겨도 어댑터는 최종 답을 계속 기다려. 이 한도는 브리지의 저장량을 제한하지 않아.
- 브리지는 dot을 이벤트로 깨울 수 있어(`wakeable = true`). 다만 웹훅 수락 뒤 처리는 비동기라서 짧은 요청도 몇 분 걸릴 수 있어.

## 2. 위치와 출처
- `crates/providers/src/dots/`
  - `client.rs`: 브리지 HTTP API 클라이언트(`reqwest` `ClientBuilder::unix_socket`, Unix 소켓 전용, 리다이렉트 안 따라감, 응답 크기 상한).
  - `mod.rs`: `Provider` 구현, polling, 상태 매핑.
  - `settings.rs`: `[agents.dots]` 설정 파싱.
  - `keys.rs`: Keychain 키 3개 생성·읽기.
- `crates/cli/src/dots.rs`: `nunchi dots`의 `serve`, `owner-key`, `subscriptions`, `revoke`, `rotate-key` 명령을 처리해(`rotate-key`는 `dots/rotate.rs`).
- `crates/cli/src/dots/serve.py`(작은 실행기, 바이너리에 `include_str!`로 넣음): dots-bridge의 `Settings`·`create_app`을 불러 TCP와 Unix 소켓에서 함께 서빙해.
  `serve`가 실행 때마다 `$NUNCHI_HOME/dots/serve.py`(0600)로 쓰고 `<venv>/bin/python -I`로 실행해. `serve`는 키를 읽기 전에 `dots/bridge.lock`을 배타 잠금하고, 잠근 채로 `serve.py`에 넘겨 브리지가 끝날 때까지 유지해. 그래서 겹치는 재시작이 서로의 소켓을 지우거나, 키를 읽는 사이에 키 회전이 끼어들지 못해.
  `serve.py`는 잠금 파일을 직접 열지 않아. 넘겨받은 잠금이 이 홈의 `bridge.lock`이 아니면 시작하지 않아.
  launchd가 띄우면 `serve.py`는 포트를 직접 열지 않고 launchd가 연 소켓을 넘겨받아. 소켓이 없거나 주소·포트가 다르면 시작하지 않아.
- dots-bridge 코드는 옮기지 않아. 별도 프로세스로 실행만 하니 `THIRD_PARTY_NOTICES.md`에는 "실행 의존(벤더링 안 함)"으로 출처와 커밋만 적어.
- 소켓 디렉터리 소유자를 확인할 때는 기존 잠금 파일에 있던 `rustix`의 `getuid`를 써.

## 3. 사이드카 설치와 키
- `nunchi dots serve`와 `nunchi dots revoke`는 잠금 파일을 만들거나 DB와 키를 읽기 전에 샌드박스 안에서 설치 정보를 확인해.
  `nunchi service install`에 Dots를 포함하면 다른 비서의 토큰을 읽거나 설치를 바꾸기 전에 같은 검사를 해.
  launchd로 띄웠을 때 거절된 이유는 `$NUNCHI_HOME/logs/bridge-dots.log`에 남아. 이때도 브리지의 폴더, DB, 키는 건드리지 않아.
  `dots-bridge`의 `direct_url.json`에 기록된 Git 커밋은 CI가 설치하는 커밋과, `uvicorn`과 `h11`의 버전은 이 빌드의 의존성 목록과 같아야 해.
  하나라도 다르거나 확인할 수 없으면 아래 절차대로 가상환경을 다시 만들어. `installed.txt`를 고쳐도 달라지지 않아.
  브리지 저장소와 연결 제한이 내부 구현에 의존하는 이 세 패키지만 비교해. 다른 기종에서 따로 만드는 목록도 이 셋은 같아야 하지만 나머지 의존성은 달라도 돼. 설치 정보 비교로 파일 변조까지 알아낼 수는 없어.
- 설치(사람이 1회): Python 3.11 가상환경을 `$NUNCHI_HOME/dots/venv`에 만들어. 설치한 nunchi 버전의 목록(`.github/dots-bridge-requirements.txt`)을 가상환경 안에 받아 그 버전과 해시로만 의존성을 설치하고, 브리지를 커밋으로 고정해 설치해. CI의 `dots-bridge` job과 같은 두 `pip install`이야. `nunchi`가 PATH에 없으면 전체 경로를 써.
  ```bash
  home="${NUNCHI_HOME:-$HOME/.nunchi}"
  venv="$home/dots/venv"
  version=$(nunchi --version) &&
  { printf '%s\n' "$version" | awk '/^nunchi [0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$/ { ok = 1 } END { exit !(ok && NR == 1) }' || { echo "stop: nunchi --version printed: $version" >&2; false; }; } &&
  { [ ! -e "$venv" ] || { echo "stop: $venv already exists" >&2; false; }; } &&
  python3.11 -c 'import platform, sys; sys.exit(None if (sys.version_info[:2], sys.platform, platform.machine()) == ((3, 11), "darwin", "arm64") else "stop: this list is for Apple Silicon and Python 3.11")' &&
  mkdir -p "$home/dots" &&
  chmod 700 "$home" "$home/dots" &&
  python3.11 -m venv "$venv" &&
  curl --proto '=https' --proto-redir '=https' -fsSL -o "$venv/requirements.txt" "https://raw.githubusercontent.com/Just-Simple0/nunchi/v${version#nunchi }/.github/dots-bridge-requirements.txt" &&
  "$venv/bin/pip" install --require-hashes --only-binary :all: -r "$venv/requirements.txt" &&
  "$venv/bin/pip" install --no-deps --no-build-isolation \
    'git+https://github.com/uezo/dots-bridge@46010a7bd840ae673cccf432d321e53732243152' &&
  "$venv/bin/pip" freeze > "$venv/installed.tmp" &&
  mv "$venv/installed.tmp" "$venv/installed.txt"
  ```
- **가상환경의 기록은 그 안에 있어.** `requirements.txt`는 받은 목록이고, `installed.txt`는 설치한 버전이야. `installed.txt`는 맨 끝에 생기니 있으면 설치가 끝난 거야. 명령이 중간에 멈추면 만들던 폴더를 휴지통으로 옮기고 다시 실행해. `already exists`로 멈췄고 그게 쓰는 중인 `venv`라면 옮기지 말고 아래 "다시 만들기"를 해. 예전에 설치한 홈에는 `dots/installed.txt`가 가상환경 밖에 있어. 첫 재설치 뒤에 휴지통으로 옮겨도 돼.
- **목록은 Apple Silicon과 Python 3.11용이야.** 다른 조합이면 아무것도 만들지 않고 멈춰. pip만으로는 다른 Python 버전에서도 이 목록이 설치될 수 있어서 먼저 확인해.
  다른 조합에서 쓰려면 목록 머리말의 명령에서 `--python-version`과 `--python-platform`을 바꿔 목록을 만들고, `curl` 줄을 그 파일을 `"$venv/requirements.txt"`로 복사하는 명령으로 바꿔. 두 `python3.11`과 확인 줄의 값도 같이 바꿔. 그렇게 만든 목록은 CI와 주간 검사를 거치지 않아.
- **이미 있는 가상환경 다시 만들기:** 목록이나 브리지 커밋이 바뀌었거나, 목록 없이 설치했던 경우야. 쓰던 것은 새것이 동작할 때까지 `venv.old`로 남겨.
  1. 위 명령에서 `venv=` 줄만 `venv="$home/dots/venv.new"`로 바꿔 실행해. 브리지는 떠 있어도 돼. 아래 단계도 같은 터미널에서 해(새 터미널이면 `home=` 줄부터 실행해).
  2. `tailscale funnel reset` → serve 중지(띄운 방식에 따른 중지와 시작은 아래 "키 회전"을 봐).
  3. 폴더 이름을 바꿔. `swapped`가 나와야 해.
     ```bash
     [ -f "$home/dots/venv.new/installed.txt" ] && [ ! -e "$home/dots/venv.old" ] &&
     mv "$home/dots/venv" "$home/dots/venv.old" &&
     mv "$home/dots/venv.new" "$home/dots/venv" && echo swapped
     ```
  4. serve 시작 → 4절대로 Funnel 재개 → `nunchi ask --wait dots "연결 확인"`으로 확인해.
  5. 동작하면 `/usr/bin/trash "$home/dots/venv.old"`

  **되돌리기(4번이 안 될 때):** `tailscale funnel reset`으로 공개 경로부터 닫기 → serve 중지 → 아래 명령(`restored`가 나와야 해) → serve 시작 → 4절대로 Funnel 재개. 실패한 `venv.new`는 휴지통으로 옮겨.
  ```bash
  [ -d "$home/dots/venv.old" ] && [ ! -e "$home/dots/venv.new" ] &&
  mv "$home/dots/venv" "$home/dots/venv.new" &&
  mv "$home/dots/venv.old" "$home/dots/venv" && echo restored
  ```
  이름을 바꾸다 멈췄으면 `ls "$home/dots"/venv*/installed.txt`로 폴더를 확인하고(`venv.old`가 쓰던 것, `venv.new`가 새것), `venv`가 없으면 `mv "$home/dots/venv.old" "$home/dots/venv"`로 쓰던 것을 되돌려.

  옮긴 가상환경의 `bin/pip` 같은 스크립트는 예전 경로를 가리켜. `"$home/dots/venv/bin/python" -m pip`로 불러. nunchi는 `bin/python`만 써서 상관없어.
- **남는 공급망 위험:** dots-bridge는 비공식 프로젝트이고 해시 목록이 아니라 커밋으로만 고정돼. 해시는 받은 파일이 목록을 만들 때와 같은지만 확인해. 목록 속 버전의 취약점은 `scripts/audit-dots-bridge.sh`가 OSV에 알려진 것만 찾고, dots-bridge 자체와 가상환경에 딸려 오는 pip는 검사하지 않아. 설치한 가상환경은 저절로 바뀌지 않으니 nunchi를 업데이트하면 목록이 바뀌었는지 봐.
  주간 검사는 `main`의 목록을 보니, 예전 버전을 설치했으면 최신 버전의 `scripts/audit-dots-bridge.sh`에 그 예전 목록(`"$home/dots/venv/requirements.txt"`)을 넣어 실행해.
- 디렉터리 `$NUNCHI_HOME/dots/`(0700): `bridge.toml`(0600), `data/bridge.sqlite3`.
  0.3.2까지는 브리지가 실행 중일 때 다른 프로그램이 읽기만 해도 SQLite 잠금이 풀린 틈에 WAL 정리가 겹쳐 DB가 손상될 수 있어.
  0.3.3부터 `serve.py`는 OAuth 초기화 때 만든 DB(0600)를 그대로 쓰고, 작업마다 SQLite 밖에서 파일을 열고 닫지 않아.
  이 앱의 `Store._execute`만 바꾸고 설치한 패키지는 건드리지 않아. 원래 메서드의 소스가 검증한 것과 다르면 시작하지 않아.
  이미 손상된 DB는 복구되지 않아. 아래 "DB가 손상됐을 때"를 봐. DB를 직접 점검하거나 바꿀 때는 여전히 브리지를 먼저 멈춰.
- **키 3개는 Keychain에만 둬:** service `nunchi`, account `dots-owner-key`·`dots-api-key`·`dots-storage-key`.
  기본 홈이 아니면 다른 Keychain 항목처럼 홈별로 account를 나눠.
  `nunchi dots serve`가 없으면 만들고(owner·api는 `token_urlsafe(32)` 상당, storage는 Fernet 키), `DOTS_BRIDGE_*` 환경 변수로만 넘겨.
  `bridge.toml`에는 키를 쓰지 않아. dots-bridge는 파일을 읽은 뒤 환경 변수 값으로 덮어쓰고 검증해(`config.py` `from_file`).
- `storage_key`를 잃으면 기존 DB를 못 열어(웹훅 주소·서명 키가 Fernet 암호화). 키를 회전하려면 DB를 버리고 다시 연결해야 해.
- **키 회전:** 같은 홈에서 `nunchi dots rotate-key <owner|api|storage>`로 지워. 이 홈의 Keychain 항목(계정 이름은 명령이 계산해)만 지우고,
  지운 계정과 남은 단계를 출력해. 키 값은 출력하지 않아. 항목이 없으면 오류(종료 코드 1)야.
  `serve`, `revoke`, `rotate-key`는 같은 `bridge.lock`을 써. 하나가 실행 중이면 나머지는 DB를 열거나 키를 읽기 전에 거절해.
  아래의 "serve 중지"와 "serve 시작"은 띄운 방식에 따라 달라. launchd는 죽은 브리지를 다시 띄우니까 프로세스를 죽여서는 멈출 수 없어.
  - `nunchi service`로 띄웠을 때: 중지는 `nunchi service uninstall`(데몬과 inbox도 함께 멈춰), 시작은 전에 쓴 비서를 모두 적은 `nunchi service install …`.
  - 터미널에서 띄웠을 때: 중지는 Ctrl-C, 시작은 `nunchi dots serve`.

  `nunchi dots revoke`는 로컬 DB의 OAuth 권한과 구독을 **전부** 해지해. 반드시 Funnel을 닫고 serve를 중지한 뒤 실행해. 해지에 실패하면 키나 DB를 옮기지 말고 원인을 먼저 확인해.
  **`revoke`가 끝날 때까지 다른 프로그램으로 DB를 열지 마.** `sqlite3`로 읽기만 하는 경우도 마찬가지야.
  `revoke`는 브리지 패키지의 명령을 그대로 실행해서 `serve.py`의 잠금 보호가 적용되지 않아. `bridge.lock`은 nunchi 명령끼리만 막아 줘.
  - `owner_key` 유출·의심: `tailscale funnel reset` → serve 중지 → `nunchi dots revoke` 성공 확인 → `nunchi dots rotate-key owner` →
    serve 시작(새 키 생성) → 4절대로 Funnel 재개 → 플러그인 다시 연결 → dot에게 재구독 요청.
    DB에 OAuth·구독 행이 남아 있거나, 테이블이 있는데 확인할 OAuth·구독 테이블 중 일부가 없으면 `rotate-key owner`가 거절해(테이블이 하나도 없으면 빈 DB로 봐).
    테이블이 없다고 나오면 `nunchi dots revoke`를 실행해. 빠진 테이블을 만들어 줘. 그래도 반복되면 설치한 dots-bridge가 고정 버전과 다른지 확인해.
  - `api_key`: `tailscale funnel reset` → serve 중지 → `nunchi dots rotate-key api` → serve 시작 → 4절대로 Funnel 재개.
    데몬은 다음 작업부터 새 키를 읽어.
  - `storage_key`: `tailscale funnel reset` → serve 중지 → 기존 키가 있을 때 `nunchi dots revoke` 성공 확인 →
    `data/bridge.sqlite3`와 부속 파일(`-wal`·`-shm`·`-journal`)을 소유자만 읽을 수 있는 다른 디렉터리로 이동 → `nunchi dots rotate-key storage` →
    serve 시작 → 4절대로 Funnel 재개 → 처음부터 연결해. DB 파일이 남아 있으면 `rotate-key storage`가 거절해.
- **DB가 손상됐을 때:** `nunchi dots revoke`와 `nunchi dots rotate-key owner`가 "is damaged"라고 거절해. 권한이 남았는지 확인할 수 없어서야. 그냥 `serve`만 하면 로그에 `DatabaseError`가 남아.
  `tailscale funnel reset` → serve 중지 → `data/bridge.sqlite3`와 부속 파일(`-wal`·`-shm`·`-journal`)을 소유자만 읽을 수 있는 다른 디렉터리로 이동 → (키를 바꾸던 중이면 `rotate-key` 다시 실행) →
  serve 시작(빈 DB를 새로 만들어) → 4절대로 Funnel 재개 → 플러그인 다시 연결 → dot에게 재구독 요청.
  OAuth 권한과 구독은 이 DB에만 있으니 옮기면 예전 연결은 모두 끊겨. 옮긴 파일을 되돌려 놓으면 그 권한도 되살아나니 다시 넣지 마. 브리지에만 있던 답도 새 DB에는 없어.
- 테스트용 소켓(`bridge_socket`)을 쓰면 키와 함께 브리지 DB·설정·소켓도 운영과 다른 경로를 써(같은 홈에서 운영 DB를 열지 않음).
  DB와 설정은 `dots/test-<해시>/`에 두고 기본 Python은 계속 `dots/venv/bin/python`을 써. 홈 밖의 Python을 따로 지정해도 돼.
  소켓은 소유자 전용(0700) 폴더에 절대 경로로 지정해. `serve`는 그 경로의 소켓만 만들거나 지우고 권한을 바꿀 수 있어.
  폴더와 그 안의 `bridge.lock`은 메타데이터만 확인해. 다른 파일을 쓸 권한은 추가하지 않아.
- DB의 메시지 본문·답은 암호화되지 않아. nunchi 원장과 같은 수준(소유자만 읽기)으로 다뤄.
- 브리지를 시작할 때와 그 뒤 하루마다 브리지의 `prune`을 실행해. 만료된 지 30일이 지난 `messages` 행만 지우고 전송 대기·전송 중인 행은 남겨.
  답을 기다리는 메시지, `received_messages`의 수신 기록, OAuth 정보와 구독, nunchi 원장은 지우지 않아. 정리에 실패하면 경고를 남기고 계속 요청을 받아.
- macOS의 `/usr/bin/sandbox-exec`로 `serve`와 `revoke`를 실행해. 이 프로그램이 없으면 격리 없이 실행하는 대신 오류로 멈춰.
  브리지는 `data/` 안에만 파일을 쓸 수 있어. `serve`는 지정한 소켓도 관리하고, launchd로 띄우면 로그와 회전본 한 개에도 쓸 수 있어.
  nunchi가 시작 전에 `data/`를 만들고 권한을 0700으로 맞춰. 심볼릭 링크면 거절해. `bridge.lock`은 읽기 전용으로 넘겨.
  `$NUNCHI_HOME` 안에서 파일 내용을 읽을 수 있는 곳은 브리지 폴더, 공용 `dots/venv/`, launchd가 넘긴 로그와 회전본이야. 홈과 `dots/` 자체의 메타데이터 조회는 허용해.
  실행할 수 있는 프로그램은 설정한 Python뿐이야. 가상환경 경로와 실제 실행 파일, macOS 프레임워크가 다시 실행하는 `Python.app` 경로만 허용하고 `-B`로 바이트코드 캐시를 쓰지 않게 해.
  `$NUNCHI_HOME` 안의 `bridge_python`은 `dots/venv/` 아래만 허용해. 홈 안의 다른 경로를 지정하면 설치 사전 검사와 `serve`·`revoke`에서 거절해.
  데몬의 `nunchi.sock` 연결, Keychain 서비스 조회, launchd 작업 생성, Launch Services로 앱 열기, Apple 이벤트 전송과 관련 서비스 조회도 막아.
  **별도 사용자로 실행하는 건 아니야.** 같은 macOS 사용자 권한으로 실행하고, 웹훅을 포함한 네트워크와 `$NUNCHI_HOME` 밖의 다른 파일 읽기는 제한하지 않아.
  브리지 자체는 전달받은 키와 DB를 읽을 수 있으니 신뢰하는 Python과 패키지만 써.
- `nunchi dots owner-key`는 표준 출력이 TTY일 때만 `owner_key`를 보여 줘. OAuth 동의 페이지에만 입력하고 기록하지 마.

## 4. 연결 절차 (사람이 1회)
**상시 실행(macOS, 권장):** 3절대로 설치하고 `[agents.dots]`를 설정한 뒤 `nunchi dots serve` 대신 LaunchAgent로 띄워.
로그인할 때 시작하고 죽으면 다시 떠. 공통 동작은 `pickle-inbox.md` 1절의 상시 실행을 봐.
```sh
nunchi service install dots
nunchi service status
```
- Pickle·Duet도 쓰면 `nunchi service install pickle duet dots`야. 이미 설치한 비서를 모두 적어야 해.
- `status`에서 브리지는 인증 없이 열려 있는 `/health`가 200이면 `answering=true`야.
- 설치 전에 터미널의 `nunchi dots serve`를 꺼. 설정이 틀렸거나 `bridge_python`이 실행 파일이 아니거나 포트가 쓰이고 있으면 아무것도 바꾸지 않고 거절해.
  키는 없어도 돼. 처음 뜰 때 만들어.
- 업데이트: nunchi를 새로 빌드했거나 `redirect_uri` 같은 설정을 바꿨으면 같은 `install`을 다시 실행해. 데몬도 함께 다시 시작해.
  열린 MCP 연결은 최대 30초 기다렸다가 끊어. 그사이 포트는 launchd가 쥐고 있어서 Funnel은 열어 둬도 돼. `bridge_port`를 바꿀 때만 Funnel을 닫고 `uninstall`한 뒤 다시 설치해.
- 로그는 `$NUNCHI_HOME/logs/bridge-dots.log`야(소유자만 읽기, 5 MiB 파일 최대 두 개). 요청 URL은 남기지 않고,
  브리지가 쓰는 라이브러리의 경고·오류와 예외는 내용 없이 종류와 코드 위치만 남겨. 내용에 콜백 주소나 토큰이 섞일 수 있어서야.
  문구를 그대로 남기는 건 `serve.py`가 스스로 낸 거절과 `dots_bridge` 로거, 예외를 처리하는 중이 아닐 때의 uvicorn 로그뿐이야.
  남은 한계: traceback을 글로 만들어 예외 처리 밖(다른 태스크 등)에서 uvicorn에 넘기면 예외 문구까지 로그에 남아. 고정 커밋의 브리지는 그렇게 하지 않아.
  고정 커밋의 소스를 확인했어. 서버로 돌 때 `dots_bridge` 로거는 코드에 고정된 오류 코드나 예외 종류 이름만 남겨(`bridge.py`의 `_run_worker`). 커밋을 바꾸면 다시 확인해.
  Python이 `serve.py`를 실행하기 전에 죽으면 로그가 남지 않아.
- nunchi는 Funnel을 직접 열거나 닫지 않아. 아래처럼 사람이 해.

1. Funnel(사람이 직접): 스파이크 때 만든 루트 `/` 같은 예전 규칙이 있으면 먼저 `tailscale funnel reset`을 실행해.
   `public_base_url = "https://<기기>.<tailnet>.ts.net"`(포트 없음)으로 설정하고 브리지를 띄운 뒤(`nunchi service install …` 또는 `nunchi dots serve`) 별도 터미널에서 공개해.
   `config.toml`의 `bridge_port`를 바꿨으면 첫 줄의 `8765`를 그 값으로 바꿔.
   ```sh
   port=8765
   for p in /.well-known /authorize /token /revoke /consent /mcp; do
     tailscale funnel --bg --set-path=$p "http://127.0.0.1:$port$p"
   done
   tailscale funnel status
   ```
   Dots만 쓰면 `status`에 이 여섯 경로만 나와. `/v1`과 루트 `/`는 없어야 해. 끝낼 때는 `tailscale funnel reset`.
   **여기서는 브리지 경로만 열어.** 다른 서버의 경로는 그 서버를 실행하는 사람만 열어. 아무도 잡지 않은 포트를 공개하면 이 Mac의 아무 프로그램이나 그 포트를 잡을 수 있어.
   `reset`은 모든 경로를 닫으니, 쓰고 있는 다른 서버의 경로(Pickle `/v1`은 [pickle-inbox.md](pickle-inbox.md) 1절, Duet `/duet`은 [duet.md](duet.md) 5절)도 각 문서대로 다시 열어.
   2026-12-22 tailnet 전용 `tailscale serve`에서 **루트 `/`를 브리지에 연결했던 예전 설정**으로는
   `/v1/ping`·`/v1/inbox/count`가 inbox에 경로 그대로, `/mcp`·`/.well-known/*`·`/v10`이 브리지로 갔어.
2. `tailscale funnel status`에서 브리지 여섯 경로와, 지금 실행 중인 다른 서버의 경로만 있는지 확인해. `/v10`·`/api`·`/health`는 공개 대상이 아니야.
3. chatgpt.com/plugins에서 커스텀 MCP 서버를 등록해. URL은 `https://<기기>.<tailnet>.ts.net/mcp`야.
   - 인증 OAuth, 등록 방식 "사용자 정의 OAuth 클라이언트", 클라이언트 ID `dots-bridge`, 시크릿 비움, 토큰 엔드포인트 인증 `none`.
   - 필수 권한 범위는 한 줄에 하나씩 `events:read`, `messages:reply`. PKCE(S256) 체크를 켜.
   - 인증·토큰 URL은 탐색으로 채워져(`/authorize`, `/token`). 권한 부여 서버 기본 URL은 `https://<기기>.<tailnet>.ts.net/`, 리소스는 `…/mcp`.
   - 탐색 결과가 바뀌면 ChatGPT가 콜백 주소를 새로 만들고 클라이언트 ID를 비워. 마지막으로 보이는 콜백 주소를 써.
   등록 화면의 콜백 주소를 `[agents.dots] redirect_uri`에 넣어. `nunchi service`로 띄웠다면 같은 `install`을 다시 실행하고,
   터미널에서 띄웠다면 Funnel을 끄고 serve를 재시작한 뒤 Funnel을 다시 열어. 그다음 "플러그인으로 생성"을 눌러.
   브리지는 `redirect_uri`가 비면 `/authorize`에서 `Client ID 'dots-bridge' not found`(400)를 돌려줘.
4. 동의 페이지에서 `owner_key`를 입력해.
5. dot에게 구독과 응답 방식을 지시해. 아래 문장을 기본 안내로 문서에 넣어(dots-bridge README 4단계 기반).
   "get_current_user로 연결을 확인하고 app.message.created(channel="default")를 구독해. 각 이벤트의 data.text는 내 요청이야.
   진행은 report_progress로, 최종 답은 같은 request_id로 reply_to_app으로 보내. 행동은 평소 승인 규칙을 따라."
6. `nunchi dots subscriptions`로 활성 구독을 확인해. Unix 소켓으로만 조회하고 한 줄에 ID, 채널, 만료 시각을 보여 줘.
- 구독 기본 수명은 24시간이야(`subscription_ttl_seconds`). ChatGPT가 `refreshBefore` 전에 갱신해. 만료되면 dot에게 다시 구독을 부탁해야 해.
- OAuth access 1시간, refresh 30일. 30일 넘게 안 쓰면 다시 연결해야 할 수 있어(미확인).
- 동의를 끝내지 않은 로그인이 256건 쌓이면 새 로그인이 최대 5분 동안 막힐 수 있어. 이 한도와 만료 시간은 dots-bridge 자체에서만 바꿀 수 있어.

## 5. 보내기와 응답 polling
- `send`:
  1. `POST /api/messages {"text": prompt, "channel": <설정>, "idempotency_key": <task id>, "metadata": {"nunchi_task": <task id>}}`
     → 202 `request_id`. 작업 ID를 멱등 키로 넘겨서, 연결 오류로 다시 보내도 같은 요청 하나만 생겨(#34의 교훈을 처음부터 반영).
     연결 오류(응답 없음)일 때만 같은 키로 최대 3회 다시 보내. 4xx는 다시 보내지 않아.
  2. `poll_interval_secs`(기본 5초)마다 `GET /api/messages/{request_id}`와 `GET /api/messages/{request_id}/responses?after=<seq>`를 불러.
  3. `delivery_status = accepted`가 처음 보이면 `Delivered`를 내보내.
  4. `progress` → `Progress(text)`, `reply` → `Reply(text)`(작업 완료), `cancel` → `Failed("superseded by <id>")`.
  5. 상태로 바로 끝내는 경우(위에서부터 먼저 맞는 것 하나만 적용):
     - `superseded_by`가 있으면 상태만으로 끝내지 않고 `cancel` 응답 메시지를 기다려 4번처럼 `Failed("superseded by <id>")`로 끝내.
     - `delivery_status = failed`·`cancelled`이고 비어 있지 않은 `error` 코드가 있으면 `Failed(<코드>)`. `reply_status`보다 먼저 봐.
       `authorization_revoked`·`subscription_removed`·`subscription_expired`·`webhook_http_410`은 뒤에 "reconnect the plugin and ask the dot to subscribe again"을 붙여.
     - `delivery_status = failed`·`cancelled`인데 코드가 없고 `reply_status`가 `cancelled`·`expired`가 아니면 `Failed("dots delivery failed")`.
     - `reply_status = expired` → `Failed("dots did not reply within …")`.
     - `reply_status = cancelled`(코드 없음) → 응답을 더 기다리지 않고 플러그인 재연결과 재구독을 안내해.
  6. `max_wait_secs`(기본 3600, 브리지 `reply_timeout_seconds`와 같음)가 지나면 `Failed`.
- 수락 뒤 구독(4절, 기본 24시간)이 단순 만료되면 브리지가 별도 신호를 보내지 않아. 답이 없으면 `max_wait_secs`에 이르러서야 실패하니 dot에게 다시 구독해 달라고 해.
- 409 중 `no_subscription`일 때만 `Failed("no active dots subscription: ask the dot to subscribe to app.message.created")`. 다른 409는 검증한 오류 코드만 HTTP 상태와 함께 보여 줘.
- 401(키 불일치) → `Failed("dots-bridge rejected the API key: restart nunchi dots serve")`. 연결 거부 → `Failed("dots-bridge is not running")`.
- 프롬프트는 16,000자까지만 받아. 넘으면 보내지 않고 실패해(브리지 본문 상한 300 KiB 안쪽).
- 답 텍스트는 최대 64,000자(브리지 도구 상한)야. 비서 응답이라 신뢰할 수 없는 데이터로 다뤄. MCP 울타리는 기존 그대로 적용돼.
  MCP의 작업 조회는 답을 20,000자까지만 보여 줘. 나머지는 터미널의 `nunchi status <작업 id>`나 웹 대시보드의 작업 상세에서 봐.
- 데몬 재시작: 허브가 끝나지 않은 작업을 실패로 기록해. 그 뒤 dot이 보낸 답은 브리지 DB에만 남아.
  이를 원장에 늦게 붙이는 기능은 후속 이슈로 남겨(`state`에 `request_id`를 저장해 두면 나중에 붙일 수 있어).

## 6. 승인과 kill switch
- **승인 카드:** 없음(`approvals = false`). dot의 결제·발송 같은 확인은 ChatGPT 안에서 사람이 처리하고 브리지로 오지 않아.
  nunchi는 그 대기를 볼 수 없어서 작업이 오래 `working`으로 보일 수 있어. 문서와 `list_agents`에 그대로 드러내.
- **kill switch:** 공식 경로라 계정 정지·경고에 해당하는 신호를 이번 조사에서 찾지 못했어. `Blocked`로 매핑하는 응답은 두지 않아.
  구독 만료·OAuth 해지·브리지 중단은 차단이 아니라 설정 문제라서 `Failed`와 안내 문구로 돌려줘.
  실제 사용 중 OpenAI 쪽 정책 거절 응답 모양을 보면 그때 매핑을 추가해(8절 미확인).
- 피드백 고리: dot의 행동이 다시 `app.message.created`를 만들지 않아(이벤트는 nunchi가 보낸 요청에서만 생겨).

## 7. transport와 capability
- `[agents.dots] transport = "official"`만 받아. 다른 transport는 시작 오류야.
- capability: `delivery = poll`(어댑터가 로컬 브리지를 polling), `wakeable = true`, `files = false`, `approvals = false`, `transport = official`.
```toml
[agents.dots]
transport = "official"
public_base_url = "https://<기기>.<tailnet>.ts.net"        # serve가 bridge.toml에 써
redirect_uri = "https://chatgpt.com/…"                    # 등록 화면의 콜백 주소
# 선택: bridge_port(8765, Funnel용 TCP), channel("default"), poll_interval_secs(5), max_wait_secs(3600),
#       bridge_python("$NUNCHI_HOME/dots/venv/bin/python", 절대 경로만)
# bridge_socket은 테스트 전용이야(절대 경로). 모르는 키는 시작 오류야.
```
- 데몬과 `nunchi dots subscriptions`는 항상 Unix 소켓(기본 `$NUNCHI_HOME/dots/bridge.sock`)으로만 브리지에 붙어. TCP로는 `api_key`를 보내지 않아.
  기본·테스트 소켓 모두 부모 디렉터리가 현재 사용자 소유이고 권한이 0700일 때만 요청을 보내.
  소켓이 없거나 연결이 거부되면 `Failed("dots-bridge is not running")`야.
- `bridge_python`은 키를 받는 실행 파일이라 절대 경로만 받아(PATH·현재 디렉터리 검색 없음). 자식 환경은 비우고 필요한 변수만 넘겨.

## 8. 검증과 단계
1. **스파이크(사람, Rust 코드 없음):** 3·4절 절차를 `dots-bridge` CLI로 직접 해 보고, `dots-bridge send "연결 확인. 짧게 답해 줘" --wait --timeout 600`이 답을 받는지 확인해.
   스파이크용 키는 임시 `bridge.toml`에 두고, 끝나면 Funnel을 닫고 브리지를 중지한 뒤 `dots-bridge revoke`와 플러그인 연결 해제로 폐기해.
   **결과(2026-12-22, 통과):** 내 계정에서 MCP Events가 동작해. 보낸 뒤 웹훅은 바로 `accepted`(200)이고, `reply_to_app` 답까지 약 21초 걸렸어.
   `:8443`은 ChatGPT가 닿지 못해서 443 경로 분기로 바꿨어(0절 2번). 키와 연결은 폐기했어(`revoke`, 구독 0건).
   참고: 내장 실행기는 요청 로그를 꺼 둬(`access_log=False`).
2. **어댑터:** 2·3·5·7절 구현. Unix 소켓 가짜 브리지(axum)로 202·409·401·진행·답·취소·만료·연결 오류 재전송(같은 멱등 키)을 테스트해.
   Keychain은 테스트에서 가짜 저장소를 써. 운영 항목(`nunchi/*`)을 건드리지 않아.
   실제 브리지를 쓰는 테스트는 `NUNCHI_DOTS_BRIDGE_PYTHON`에 고정 커밋 가상환경의 python을 지정해야 돌고, 없으면 건너뛰어(CI의 `dots-bridge` job은 건너뛴 테스트가 있으면 실패해).
   CI에서는 job `dots-bridge`가 돌려. 남의 Python 코드를 실행하니 시크릿, 쓰기 권한, 공유 캐시를 주지 않고 `rust` job과 나눴어.
   브리지는 커밋으로, 의존성은 `.github/dots-bridge-requirements.txt`의 버전과 해시로 고정해(wheel만 설치). PyPI나 GitHub가 멈추면 이 job만 실패해.
   3절의 설치도 같은 목록을 써. 고정 커밋을 바꾸면 목록 머리말의 명령으로 다시 만들고, 3절과 `ci.yml`의 커밋도 같이 바꿔.
3. **실계정:** 운영 홈에서 CLI `nunchi ask --wait dots "…" --timeout 900`과 OMO MCP `send_task` → `get_result`가 `completed`면 연동 완료야.
- **3단계 결과(2026-12-22, 통과):** 운영 홈에서 Funnel 7규칙(`/v1` + 브리지 6경로, 루트 없음)으로 등록·OAuth·구독이 됐어.
  CLI `ask --wait dots` completed(약 25초), OMO MCP `send_task` completed(약 15초), 진행 보고가 있는 작업도 delivered → progress → reply로 끝났어(약 75초).
  첫 MCP 시도는 polling(5초)과 uvicorn keep-alive(5초)가 겹쳐 닫힌 연결을 재사용하다 실패했어. 연결 재사용을 끄고 조회 GET을 재시도하도록 고친 뒤 통과했어.
  dot이 "기존 구독 유지"라고 답해도 실제 구독은 없을 수 있어(스파이크 때 폐기한 옛 연결). `nunchi dots subscriptions`로 확인해.
- 사이드카와 Funnel 없이 쓰는 Slack 경로(`transport = "slack"`)는 `slack.md`를 봐.
- 미확인: OpenAI 쪽 정책 거절 응답 모양, refresh 토큰 만료 뒤 동작, 긴 작업의 보통 지연, `:8443` 실패 원인도 아직 몰라.

## 9. 대체 경로 (이번 범위 아님)
- Slack: Dots는 공식 Slack 연동을 지원해(`PROJECT_CONTEXT.md`). P6에서 `transport = "slack"`으로 추가해.
- Rust 재구현: MCP Events 서버(OAuth·이벤트 3종·Standard Webhooks 서명·공개 IP 검증)를 Rust로 직접 만드는 길이야.
  사이드카가 안정되고 Python 의존을 없애야 할 때 다시 검토해.

## 10. 작업 나누기(워커)
- 2026-12-22 민감 리뷰 후속(0절 5번): Unix 소켓 전환, `serve.py` 실행기, Funnel 경로 한정, `bridge_python` 절대 경로, 테스트 소켓의 별도 DB·설정, 키 회전 문서,
  빠진 테스트(심볼릭 링크 거절, 리다이렉트 미추종, TOML 인용, 테스트 계정 접미사, 키 생성 실패, 포트 선점 시 키 미전송)는 워커 한 명이 맡아.
- 워커 1: `dots/{client,mod,settings}.rs`와 가짜 브리지 테스트, `providers/lib.rs` 등록.
- 워커 2: `dots/keys.rs`와 `nunchi dots serve`(Keychain 키 생성·환경 변수 전달·`bridge.toml` 작성·자식 프로세스 종료 전달), AGENTS.md COMMANDS.
  `docs/providers/pickle-inbox.md`의 Funnel 안내도 443 경로 분기(4절 1번)에 맞춰 고쳐.
- 코디네이터: 스파이크 안내와 결과 기록, 게이트 4개·CLI QA, PR·리뷰. Keychain·외부 노출이 걸려서 민감 리뷰(fable·astra) 대상이야.
