# 설치, 업데이트, 삭제

[English](install.md) | 한국어 | [简体中文](install.zh-CN.md) | [日本語](install.ja.md) | [Español](install.es.md)

기본 설치 명령은 [README](../README.ko.md#설치)에 있어.

## 옵션

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.3 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

## 확인되는 것과 안 되는 것

스크립트는 받은 파일의 SHA-256이 릴리스의 `SHA256SUMS`와 다르면 설치하지 않아. 전송 중에 깨진 파일은 걸러 내지만, 체크섬도 같은 릴리스에서 받으니 누가 릴리스를 통째로 바꿔치기하면 막지 못해. 설치 스크립트 자체도 확인해 주지 않아. curl로 받은 파일에는 macOS의 격리(quarantine) 표시가 붙지 않아서, macOS가 처음 실행할 때 하는 검사도 거치지 않아. 그래서 체크섬과 아래의 출처 증명이 중요해.

파일이 이 저장소의 릴리스 워크플로에서 만들어졌는지까지 보려면 설치 스크립트 대신 [GitHub CLI](https://cli.github.com)로 받아 확인한 뒤 풀어서 써. GitHub에 로그인해야 확인할 수 있으니, 처음이면 `gh auth login`을 한 번 실행해. 마지막 줄의 `v0.3.3`은 받은 버전으로 바꿔. 브라우저로 받으면 macOS가 서명 없는 파일이라며 실행을 막을 수 있어. Intel Mac이면 파일 이름의 `aarch64`를 `x86_64`로 바꿔.

```bash
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.3
```

이 확인도 코드가 안전하다는 뜻은 아니야. 어디서 어떤 커밋으로 빌드했는지만 알려 줘.

## 업데이트

`nunchi --version`으로 지금 버전을 확인하고 해당하는 쪽을 따라 해. 두 쪽 모두 "새 버전 설치하기"로 끝나.

### 0.2.0 이하에서 올릴 때

0.3.0부터는 데몬을 처음 켤 때 기록 데이터베이스를 올려서, 그 뒤에는 0.3.0보다 예전 버전으로 열 수 없어. 진행 중인 작업을 끝낸 다음 먼저 백업해:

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

`backup ok`가 나오지 않으면 멈추고 업데이트하지 마. 이미 있는 백업은 덮어쓰지 않아. `ledger-before-0.3.0.db`가 이미 있으면 그대로 둬. 0.3.0 이상을 한 번이라도 켰다면 되돌릴 방법은 그 파일뿐이야. 새로 만드는 건 0.3.0 이상을 아직 켜지 않았을 때만 해. 그때는 예전 파일을 안전한 곳으로 옮기고 다시 실행해.

쓰던 버전으로 되돌리려면 [배포 점검표](release-checklist.md#예전-버전으로-되돌리기)를 따라 해. 한 단계라도 적힌 대로 되지 않으면 아무것도 켜지 말고 거기 있는 [그만두기](release-checklist.md#그만두기)로 가. 줄이면 이래:

1. 열려 있는 공개 주소를 적어 두고 닫은 다음, 데몬과 서버를 꺼(자동 실행을 쓴다면 `nunchi service uninstall`).
2. 데이터 폴더에서 `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`를 실행해. `ok`와 0.2.0의 번호인 `7`이 나오고(0.1.0은 더 작아) `ls -l`의 날짜가 네가 돌아가려는 때일 때만 계속해.
3. `ledger.db`, `ledger.db-wal`, `ledger.db-shm`을 폴더 밖으로 옮기고, 백업을 `ledger.db`로 복사한 뒤, `NUNCHI_VERSION`으로 쓰던 버전을 설치해 전에 켜던 방식대로 켜.
4. `nunchi --version`과 `nunchi ask --wait echo "안녕"`으로 확인하고, 비서에게 더한 부탁 안내문을 빼. 그다음 전에 열려 있던 공개 주소만 다시 열고 해가 없는 일을 하나 맡겨 봐.

백업 뒤에 기록한 것은 모두 사라지고, 백업할 때 끝나지 않았던 inbox 작업은 다시 넘어갈 수 있어.

### 0.3.0이나 0.3.1에서 올릴 때

기록은 이미 0.3.3이 쓰는 형식(원장 스키마 8)이라 백업은 꼭 하지 않아도 돼. 위의 백업 명령은 실행하지 마. 이 원장은 일부러 거절해. 바로 새 버전을 설치해.

되돌리려면 쓰던 버전을 다시 설치하고 업데이트한 뒤와 같은 방법으로 다시 시작해. 아래 명령은 0.3.1용이야. 0.3.0을 썼으면 그 번호로 바꿔. 원장은 그대로 둬. 다른 폴더에 설치했다면 여기에도 `NUNCHI_INSTALL_DIR`로 그 폴더를 적어.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.1 sh
```

### 새 버전 설치하기

**Dots의 공식 경로를 쓰고 0.3.1 이하에서 올린다면** 브리지의 Python 환경을 한 번 다시 만들어. 설치 명령을 실행한 뒤 [dots.md](providers/dots.md) 3절의 "이미 있는 가상환경 다시 만들기"를 3단계까지 하고, 아래대로 다시 시작한 다음, 4단계의 나머지(공개 경로 다시 열기와 확인)와 5단계로 마무리해. 이때 브리지는 이미 켜져 있으니 4단계의 시작은 건너뛰어. 먼저 다시 시작하면 시험하지 않은 버전이라며 nunchi가 브리지를 켜지 않을 수 있어. 이유는 알려 줘.

설치 명령을 다시 실행해. 데몬을 다시 켜면 진행 중이던 작업은 실패로 끝나니 먼저 끝내 둬. 공식 Pickle과 Duet inbox에 있는 작업은 예외야. 설치된 버전이 최신 릴리스보다 새로우면 바꾸지 않고 알려 줘. 그래도 낮추려면 `NUNCHI_VERSION`에 버전을 적어. 다만 예전 버전은 새 버전이 쓰던 기록을 열지 못할 수 있어. 바꾼 다음 터미널에서 켠 데몬과 서버, MCP 클라이언트를 다시 시작해. 자동 실행을 쓴다면 공식 경로를 쓰는 비서를 모두 적어 `nunchi service install <비서들>`을 다시 실행해야 새 버전으로 바뀌어.

## 삭제

자동 실행을 쓴다면 공개 주소를 닫고 `nunchi service uninstall`부터 실행해(`NUNCHI_HOME`을 정해 썼다면 같은 값으로). 그다음 아래 명령을 실행해.

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

실행 파일과 스크립트가 넣은 `PATH` 블록을 지워. 설치 폴더에 다른 파일이 있으면 블록은 남기고 직접 지우는 방법을 알려 줘. 다른 폴더에 설치했다면 `sh` 앞에 `NUNCHI_INSTALL_DIR`로 그 폴더를 적어. 설정과 기록(`~/.nunchi`), Keychain의 로그인 값은 그대로 남아.
