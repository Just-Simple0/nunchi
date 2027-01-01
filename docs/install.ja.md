# インストール、アップデート、アンインストール

[English](install.md) | [한국어](install.ko.md) | [简体中文](install.zh-CN.md) | 日本語 | [Español](install.es.md)

基本のインストールコマンドは [README](../README.ja.md#インストール) にあります。

## オプション

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.3 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

## 検証される点とされない点

スクリプトは取得したアーカイブの SHA-256 が同じリリースの `SHA256SUMS` と一致しない場合、インストールを中止します。転送中の破損は防げますが、チェックサムごとリリース全体が差し替えられた場合は検知できず、インストールスクリプト自体も検証しません。`curl` で取得したファイルには macOS の隔離（quarantine）属性が付かないため、初回起動時のシステム検査も行われません。そのためチェックサムと下の来歴確認が重要です。

アーカイブがこのリポジトリのリリースワークフローから生成されたことまで確認したい場合は、インストールスクリプトの代わりに [GitHub CLI](https://cli.github.com) で取得・検証してから手動で展開してください。GitHub へのログインが必要なので、初回は `gh auth login` を一度実行してください。最後の行の `v0.3.3` は、取得したバージョンに変更してください。ブラウザでダウンロードすると、未署名ファイルとして macOS に実行を止められることがあります。Intel Mac の場合はファイル名の `aarch64` を `x86_64` に置き換えてください。

```bash
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.3
```

この確認はコードの安全性を保証するものではありません。どこでどのコミットからビルドされたかを示すだけです。

## アップデート

`nunchi --version` で今のバージョンを確認し、該当する手順に従ってください。どちらも最後は「新しいバージョンのインストール」です。

### 0.2.0 以前からアップデートする場合

0.3.0 以降は、デーモンを最初に起動したときに履歴データベースをアップグレードします。その後は 0.3.0 より前のバージョンで開けなくなります。実行中のタスクを終わらせてから、先にバックアップしてください。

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

`backup ok` と表示されなければ、そこで止めてアップデートしないでください。既存のバックアップは上書きしません。`ledger-before-0.3.0.db` がすでにある場合は、そのまま残してください。0.3.0 以降を一度でも起動した後は、それが元に戻す唯一の手段です。新しく作るのは、0.3.0 以降をまだ起動していないときだけにしてください。その場合は以前のファイルを安全な場所へ移してから再実行します。

使っていたバージョンに戻すには、[リリースチェックリスト](release-checklist.md#예전-버전으로-되돌리기)（韓国語）に従ってください。書かれたとおりに進まない手順があれば、何も起動せず、同じ文書の[中止の手順](release-checklist.md#그만두기)に進んでください。要点は次のとおりです。

1. 開いている公開 URL を控えてから閉じ、デーモンとサーバーを停止します（自動起動を使っている場合は `nunchi service uninstall` を実行）。
2. データフォルダーで `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'` を実行します。`ok` に続いて 0.2.0 の番号である `7` が表示され（0.1.0 はそれより小さい数字です）、`ls -l` の日付が戻したい時点のものである場合だけ先へ進んでください。
3. `ledger.db`、`ledger.db-wal`、`ledger.db-shm` をフォルダーの外へ移し、バックアップを `ledger.db` にコピーしてから、`NUNCHI_VERSION` で使っていたバージョンをインストールし、以前と同じ方法で起動します。
4. `nunchi --version` と `nunchi ask --wait echo "hello"` で確認し、アシスタントに追加した依頼用の指示を外します。その後、以前開いていた公開 URL だけを開き直し、害のないタスクを 1 つ試してください。

バックアップ後の記録はすべて失われ、バックアップ時に未完了だった inbox タスクは再び引き渡されることがあります。

### 0.3.0 または 0.3.1 からアップデートする場合

履歴はすでに 0.3.3 が使う形式（台帳スキーマ 8）なので、バックアップは必須ではありません。上のバックアップコマンドは実行しないでください。この台帳は意図的に拒否されます。そのまま新しいバージョンをインストールしてください。

元に戻すときは、それまで使っていたバージョンをもう一度インストールし、アップデート後と同じ方法で再起動します。下のコマンドは 0.3.1 用です。0.3.0 を使っていた場合は、その番号に変更してください。台帳はそのままにします。別のディレクトリにインストールしている場合は、ここでも `NUNCHI_INSTALL_DIR` でそのディレクトリを指定してください。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.1 sh
```

### 新しいバージョンのインストール

**Dots の公式ルートを使っていて、0.3.1 以前からアップデートする場合は、** ブリッジの Python 環境を一度作り直してください。インストールコマンドを実行した後、[dots.md](providers/dots.md) の 3 節（韓国語）にある「이미 있는 가상환경 다시 만들기」の手順 1〜3 を行い、下の説明どおりに再起動してから、手順 4 の残りと手順 5 で仕上げます。ブリッジはすでに起動しているので、手順 4 の起動は省略します。先に再起動すると、テストしていないバージョンであるとして nunchi がブリッジの起動を拒否することがあります。その場合は理由が表示されます。

インストールコマンドをもう一度実行します。デーモンを再起動すると実行中のタスクは失敗になるため、先に終わらせてください。ただし公式の Pickle と Duet の inbox にあるタスクは除きます。導入済みのバージョンが最新リリースより新しい場合は上書きせず通知します。あえてダウングレードするときは `NUNCHI_VERSION` を指定してください。ただし古いバージョンは新しいバージョンが書き込んだ履歴を開けないことがあります。更新後はターミナルで起動していたデーモン、サーバー、MCP クライアントを再起動してください。launchd の自動起動を使っている場合は、利用中の公式経路アシスタントをすべて並べて `nunchi service install <アシスタント一覧>` を再実行すると、新しいバージョンに切り替わります。

## アンインストール

自動起動を使っている場合は、先に公開 URL を閉じてから `nunchi service uninstall` を実行します（`NUNCHI_HOME` を指定していた場合は同じ値で）。その後、次を実行します。

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

バイナリと、スクリプトが追加した `PATH` のブロックを削除します。インストール先に他のファイルがある場合はブロックを残し、手動で削除する方法を表示します。別のフォルダーにインストールした場合は、`sh` の前に `NUNCHI_INSTALL_DIR` でそのフォルダーを指定してください。設定と履歴（`~/.nunchi`）および Keychain の認証情報は残ります。
