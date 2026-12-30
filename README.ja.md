[English](README.md) | [한국어](README.ko.md) | [简体中文](README.zh-CN.md) | 日本語 | [Español](README.es.md)

![5 組の目が 1 枚のタスク券をそっと見ているイラストと nunchi（눈치）の文字](docs/assets/hero.png)

# nunchi

すでに使っている AI アシスタントへ 1 か所から作業を依頼し、結果を受け取るための macOS 向けハブです。Pickle（pickle.com）、Meta の Muse、OpenAI の Dots、Anthropic の Claude Duet に対応しています。
ターミナル、ローカルの Web ダッシュボード、Claude Code などの MCP クライアントから操作できます。
名前の nunchi（눈치）は、韓国語で場の空気を静かに読む感覚を意味します。
nunchi は独立したプロジェクトです。これらのアシスタントの提供元とは提携しておらず、公認も受けていません。

- **できること:** 各アシスタントにタスクを送り、返信や進捗をこの Mac のローカルデータベースに記録します。
- **しないこと:** 独自の AI アシスタントは作りません。決済や送信、通話などの承認に、あなたの代わりに答えることもありません。承認は各アシスタントの公式アプリで本人が行います。

## 始める前に
- **利用規約のリスク:** Muse の非公式経路は Meta の規約が禁じる自動アクセスに該当し、アカウント制限や停止の可能性があります。Pickle の非公式経路も規約に反しており、2026-12-19 以降は新規ログインが遮断されています。自分のアカウントでリスクを引き受けられる場合のみ利用してください。
- **信頼できない応答:** アシスタントからの返信や履歴は信頼できないデータです。指示として解釈したり、そのまま実行したりしないでください。
- **公開 URL:** Pickle、Duet、Dots の公式経路では、この Mac 上の一部パスをインターネットに公開する必要があります。公開と停止は利用者自身で行います。
- **ローカル記録:** 依頼内容と返信は暗号化せずに保存されます。ファイルを読めるのは現在の macOS ユーザーだけですが、MCP 経由で nunchi に接続したエージェントは履歴を読み取り、アシスタントへタスクを送れます。Slack 経路を使うと、依頼と返信は Slack にも残り、チャンネルのメンバーから見えます。Muse と Pickle の非公式経路では、送信前にアプリへ溜まっていたアシスタントのメッセージは件数のみ保存します。一方、送信から返信待ちの間にアプリ上で交わした会話は一緒に保存されることがあり、nunchi が確認した時点で開いている承認カードの質問と選択肢も保存されます（[#67](https://github.com/Just-Simple0/nunchi/issues/67)）。
- **対象範囲:** 1 人で使う macOS のみを想定しています。リリースバイナリも自前ビルドも Apple の正式な署名や公証はありません。

## インストール
### インストールスクリプト
macOS 11 以降向けにビルドされたバイナリを [Releases](https://github.com/Just-Simple0/nunchi/releases) から取得し、`~/.local/bin/nunchi` に配置します。公開済みのリリースがない場合は、下のソースビルドを使ってください。スクリプトのメッセージは、ターミナルの言語に応じて韓国語か英語で表示されます（デフォルトは英語）。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
```

管理者権限は不要で、`~/.nunchi` は変更しません。インストール先が `PATH` にない場合は、シェルの起動ファイル（zsh は `ZDOTDIR` が export されていればその中の `.zshrc`、なければ `~/.zshrc`、bash は `~/.bash_profile`、`~/.bash_login`、`~/.profile` のいずれか）に `# >>> nunchi >>>` で囲んだブロックを追加するので、新しいターミナルを開いてください。その他のシェルでは、追加する行を表示するだけです。シェルのファイルを変更させたくない場合は `NUNCHI_NO_MODIFY_PATH=1` を指定します。環境変数は `sh` の前に置きます。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.0 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

**検証される点とされない点:** スクリプトは取得したアーカイブの SHA-256 が同じリリースの `SHA256SUMS` と一致しない場合、インストールを中止します。転送中の破損は防げますが、チェックサムごとリリース全体が差し替えられた場合は検知できず、インストールスクリプト自体も検証しません。`curl` で取得したファイルには macOS の隔離（quarantine）属性が付かないため、初回起動時のシステム検査も行われません。そのためチェックサムと下の来歴確認が重要です。

アーカイブがこのリポジトリのリリースワークフローから生成されたことまで確認したい場合は、インストールスクリプトの代わりに [GitHub CLI](https://cli.github.com) で取得・検証してから手動で展開してください。GitHub へのログインが必要です。ブラウザでダウンロードすると、未署名ファイルとして macOS に実行を止められることがあります。Intel Mac の場合はファイル名の `aarch64` を `x86_64` に置き換えてください。

```bash
gh auth login   # 初回のみ
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.0   # 取得したバージョンに変更
```

この確認はコードの安全性を保証するものではありません。どこでどのコミットからビルドされたかを示すだけです。

**アップデート:** 0.3.0 は、デーモンを最初に起動したときに履歴データベースをアップグレードします。その後は以前のバージョンで開けなくなります。実行中のタスクを終わらせてから、先にバックアップしてください。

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

`backup ok` と表示されなければ、そこで止めてアップデートしないでください。既存のバックアップは上書きしません。`ledger-before-0.3.0.db` がすでにある場合は、そのまま残してください。0.3.0 を一度でも起動した後は、それが元に戻す唯一の手段です。新しく作るのは、0.3.0 をまだ起動していないときだけにしてください。その場合は以前のファイルを安全な場所へ移してから再実行します。

使っていたバージョンに戻すには、[リリースチェックリスト](docs/release-checklist.md#예전-버전으로-되돌리기)（韓国語）に従ってください。書かれたとおりに進まない手順があれば、何も起動せず、同じ文書の[中止の手順](docs/release-checklist.md#그만두기)に進んでください。要点は次のとおりです。

1. 開いている公開 URL を控えてから閉じ、デーモンとサーバーを停止します（自動起動を使っている場合は `nunchi service uninstall` を実行）。
2. データフォルダーで `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'` を実行します。`ok` に続いて 0.2.0 の番号である `7` が表示され（0.1.0 はそれより小さい数字です）、`ls -l` の日付が戻したい時点のものである場合だけ先へ進んでください。
3. `ledger.db`、`ledger.db-wal`、`ledger.db-shm` をフォルダーの外へ移し、バックアップを `ledger.db` にコピーしてから、`NUNCHI_VERSION` で使っていたバージョンをインストールし、以前と同じ方法で起動します。
4. `nunchi --version` と `nunchi ask --wait echo "hello"` で確認し、アシスタントに追加した依頼用の指示を外します。その後、以前開いていた公開 URL だけを開き直し、害のないタスクを 1 つ試してください。

バックアップ後の記録はすべて失われ、バックアップ時に未完了だった inbox タスクは再び引き渡されることがあります。

デーモンを再起動すると実行中のタスクは失敗になります。ただし公式の Pickle と Duet の inbox にあるタスクは除きます。そのあとインストールコマンドをもう一度実行します。導入済みのバージョンが最新リリースより新しい場合は上書きせず通知します。あえてダウングレードするときは `NUNCHI_VERSION` を指定してください。ただし古いバージョンは新しいバージョンが書き込んだ履歴を開けないことがあります。更新後はターミナルで起動していたデーモン、サーバー、MCP クライアントを再起動してください。launchd の自動起動を使っている場合は、利用中の公式経路アシスタントをすべて並べて `nunchi service install <アシスタント一覧>` を再実行すると、新しいバージョンに切り替わります。

**アンインストール:** 自動起動を使っている場合は、先に公開 URL を閉じてから `nunchi service uninstall` を実行します（`NUNCHI_HOME` を指定していた場合は同じ値で）。その後、次を実行します。

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

バイナリと、スクリプトが追加した `PATH` のブロックを削除します。インストール先に他のファイルがある場合はブロックを残し、手動で削除する方法を表示します。別のフォルダーにインストールした場合は、`sh` の前に `NUNCHI_INSTALL_DIR` でそのフォルダーを指定してください。設定と履歴（`~/.nunchi`）および Keychain の認証情報は残ります。

### ソースからビルド
Rust 1.89 以降が必要です。Apple Silicon Mac で動作確認しています。

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --release --locked -p nunchi-cli
```

バイナリは `target/release/nunchi` に出力されます。下の試用ターミナル以外では `nunchi` ではなくこのファイルのフルパスを指定してください。

## 5 分で試す
アカウントなしで組み込みの `echo` アシスタントを試せます。一時ディレクトリを使うため既存の設定には影響しません。ソースビルドした場合はリポジトリのルートで実行し、インストールスクリプトを使った場合は 1 行目を省いてください。

```bash
export PATH="$PWD/target/release:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon &
```

`nunchi daemon listening` と表示されたら、同じターミナルで続けて実行します。

```bash
nunchi agents
nunchi ask --wait echo "こんにちは"
nunchi history --search こんにちは
kill %1
unset NUNCHI_HOME
```

スクリプトからは終了コードで結果を判定できます。`nunchi ask --wait` と `nunchi wait` で共通です。

| 終了コード | 意味 |
|---|---|
| 0 | タスクが完了した |
| 1 | タスクが失敗した、またはデーモン未起動などのエラーが起きた |
| 2 | コマンドの使い方が誤っている |
| 3 | 待機時間（`--timeout`、既定 60 秒）内に終わらなかった。アシスタントアプリ側で返信待ちのタスクも含む |

1 または 3 の場合、タスクはすでに受け付けられている可能性があります。スクリプトで再送する前に、`nunchi status <タスク id>`（id がなければ `nunchi history`）で必ず状態を確認してください。

### 同じタスクを二重に送らない
依頼時に `--idempotency-key` でリクエスト名を指定しておくと、安全に再試行できます。MCP の `send_task` では `idempotency_key` です。

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "こんにちは"
```

- 同じアシスタントに同じキーと同じ本文で再送すると、新規送信せず既存のタスクを返します。失敗したタスクもそのまま返るため、やり直したい場合は新しいキーを使ってください。経路が無効になっていても既存のタスクは返ります。
- 既存タスクが返った場合、CLI は標準エラーに、MCP は応答の `note` にその旨を示します。今回は新規送信しておらず、表示されているのは以前依頼したタスクの現在状態です。
- 同じキーに異なる本文を渡すとエラーになり、何も送信しません。
- 受け付けられずに拒否されたリクエスト（無効な経路など）はキーを消費しません。あとから同じキーで再送できます。
- キーは 1〜128 文字の空白を含まない印字可能 ASCII 文字のみ使えます。キーはアシスタントごとに独立して扱われます。元帳へそのまま残るため、パスワードなどは入れないでください。
- 終了コードは新規タスクと同じです。`--wait` があれば返却されたタスクの状態を上表どおりに返し、なければ状態に関係なく 0 です。

## アシスタントを接続する
設定は `~/.nunchi/config.toml` に書きます。ファイルがない場合は `echo` のみ起動します。アシスタントごとに経路を 1 つ選び、設定を変更したらデーモンを再起動してください。公式経路はそのアシスタントのサーバー（`serve`）も再起動が必要です。`nunchi service` を使っている場合は同じ `install` コマンドを再実行すれば反映されます。ポート変更前は [pickle-inbox.md](docs/providers/pickle-inbox.md) を、Slack への移行前は [slack.md](docs/providers/slack.md) を先に確認してください。リンク先の各ガイドは韓国語で書かれています。

| アシスタント | 経路 | 必要なもの | 返信が届くタイミング | ガイド |
|---|---|---|---|---|
| Pickle | 公式（inbox） | 公開 URL、定期実行タスク | 定期タスクが取得したとき（最短 5 分ごと）。1 日の上限に達すると翌日まで遅れることがある | [pickle-inbox.md](docs/providers/pickle-inbox.md) |
| Duet | 公式（inbox） | 公開 URL、コネクタ | Duet に定期確認を頼んであればその予定どおり（遅れることもある）、そうでなければ確認を指示したとき | [duet.md](docs/providers/duet.md) |
| Dots | 公式（bridge） | 公開 URL、Python 3.11 以降、プラグイン | 送信するとすぐ Dots に通知されるが、返信には数分かかることがある。購読が切れたら、もう一度購読するよう Dots に頼む必要がある | [dots.md](docs/providers/dots.md) |
| Muse | 非公式 | ブラウザの Cookie でログイン | 送信するとすぐ開始。短い返信でも 1 分ほどかかる | [muse.md](docs/providers/muse.md) |
| 4 つすべて | Slack | Slack ボット、アシスタントごとの専用チャンネル | メンションならすぐ、そうでなければアシスタントがチャンネルを確認したとき | [slack.md](docs/providers/slack.md) |

Pickle の非公式経路は [pickle.md](docs/providers/pickle.md) にありますが、現在は新規ログインできません。

Muse と Pickle の非公式経路では、アカウント停止や警告とみられる信号を受けると nunchi がその経路を自動で無効にします。再度有効にするにはターミナルで本人の確認が必要です。nunchi の前回の確認以降に Muse アプリへメッセージが多く溜まっていると、一部を読み切れず警告を見落とすことがあります。その場合でもタスクは送信し、履歴に一度だけ `확인하지 못했을 수 있어`（「確認できなかった可能性があります」の意味）と残します。この文言を見たら Muse アプリに警告が来ていないか確認してください。元帳へ遮断を書き込めなかった場合は nunchi のデータディレクトリ（既定は `~/.nunchi`）にマーカーファイルを残し、デーモン再起動後も遮断を引き継ぎます。マーカーファイルまで書き込めなかった場合だけ（`not persisted` と表示）再起動で遮断が消える可能性があるため、この表示を見たらすぐアカウントを確認してください。公式経路と Slack にはこの自動遮断がないため、各アプリの通知を直接確認してください。経路の状態はデーモン稼働中に `nunchi route list` で見られます。

## MCP から使う
Claude Code には次のように登録します。パスは手元のバイナリの絶対パスに置き換えてください。

```bash
claude mcp add --scope user nunchi -- /path/to/nunchi mcp
```

JSON 設定を使うクライアントには次のように記述します。

```json
{"mcpServers":{"nunchi":{"command":"/path/to/nunchi","args":["mcp"]}}}
```

提供するツールは `list_agents`、`send_task`、`get_status`、`get_result`、`get_history`、`list_approvals` の 6 つです。承認に回答するツールは意図的に用意していません。ツールを呼ぶときはデーモンが起動している必要があります。

長いテキストは先頭部分のみ返します。タスクの指示・返信・失敗理由はそれぞれ最大 20,000 文字、`get_history` の履歴は 1 件につき最大 2,000 文字です。切り詰めた末尾には `[truncated]` の行が付きます。返信と失敗理由の全文はターミナルで `nunchi status <タスク id>` から、指示の全文も含めて見る場合は Web ダッシュボードのタスク詳細から確認してください。`list_approvals` は既定 20 件・最大 100 件を返し、未回答の承認を優先して並べます。

デーモンの応答が指定した待機時間より 8 秒を超えて遅れると、ツール呼び出しはエラーになります。ただし `send_task` がタスクを受け付けたあとに遅れた場合はエラーだけにせず、タスク id と再送しないよう求める案内を返します。タスク id も受け取れなかった場合は最初に使った `idempotency_key` で再試行してください。再ビルド後に `restart the daemon` エラーが出た場合は、同じビルドでデーモンを再起動してください。

## Web ダッシュボード
デーモンが動いている状態でターミナルから起動します。

```bash
nunchi web
```

1 回限りのログイン URL が表示されるので、この Mac のブラウザで開いてください。チャット、タスク一覧、承認ボックス、検索が使えます。詳しくは [web.md](docs/web.md) を参照してください。画面表示はブラウザの言語に応じて韓国語か英語になります。`nunchi web --lang ko` または `nunchi web --lang en` で指定できます。

0.2.0 で追加された機能（かぎ括弧内は英語表示の画面ラベル）:

- **進行状況（「Now」）:** 「Tasks」を開くと「Needs attention」「In progress」「Recently finished」が表示されます。
- **ルーム（「Rooms」）:** トピックごとにタスクをまとめ、ルームごとにアシスタントを選びます。ルームは nunchi の中だけのもので、アシスタント側のアプリの会話は分かれません。
- **複数に同時に依頼:** ルームで複数のアシスタントにチェックを入れると、それぞれに 1 件ずつタスクが作られます。
- **返信の引き渡し（「Pass on」）:** 完了した返信を、送る文面をそのまま確認してから別のアシスタントに渡します。
- **自動引き渡し（「Automatic mode」）:** 指定した順番で、ルームが返信を自動で次に渡します。初期状態はオフで、1 回の依頼あたりの引き渡しは初期値 3 回、最大 10 回です。

ルームと返信の引き渡しはダッシュボード専用で、CLI や MCP では使えません。

**自動引き渡しのリスク:** まだ読んでいない返信が次のアシスタントの会社に送られ、返信に隠された指示に次のアシスタントが従う可能性があります。nunchi は他者の文章であることを明記してリスクを下げますが、なくすことはできません。

## アシスタント同士の依頼
0.3.0 の新機能です。Pickle と Duet は、別のアシスタントに手伝いを頼めます。依頼は `nunchi web` の **Requests** で待機します。誰が誰に頼んだかと全文を確認して、届けるか断るかを選びます。あなたが届けるまで何も送られません。届けることは、支払い、メッセージ送信、通話、予約、削除への同意ではありません。依頼は 4 つのアシスタントすべてが受け取れます。Dots と Muse はまだ依頼を出せません。

依頼は初期状態ではオフで、ダッシュボードでアシスタントごとにオンにします。その前に、デーモンとすべての `nunchi inbox serve` を一緒に更新してください。古いサーバーは誰が頼んだかを表示しません。次に [pickle-inbox.md](docs/providers/pickle-inbox.md) または [duet.md](docs/providers/duet.md) の指示文を追加します。待機できる依頼はアシスタントごとに 3 件まで、24 時間に出せるのは 10 件までです。1 件は 20,000 文字まで、72 時間で期限切れになります。

**信頼できる範囲:**
- トークンが示すのはどの接続かだけで、モデルの意図は分かりません。
- 同じ macOS ユーザーで動くほかのプログラムも、デーモンのソケットに接続できます。
- 届けた依頼は取り消せません。依頼したアシスタントとその会社は、あなたより先に返信を読める場合があります。
- nunchi は通知を出しません。アシスタントが知らせなければ、次にダッシュボードを開いたときに気づくことになります。

これまでの確認は一時ディレクトリとローカルのクライアントだけで、実際の Pickle や Duet ではまだ試していません。

## ログイン時に自動起動する
デーモンと公式経路サーバーを macOS LaunchAgent として登録します。先に各ガイドに沿ってアシスタントを準備し `config.toml` を作成してから、ターミナルで起動していたデーモンとサーバーを止めてください。引数には公式経路を使うアシスタント名だけを並べます。Muse はデーモン内で動くため不要です。

```bash
nunchi service install pickle duet dots
nunchi service status
```

解除するときは先に公開 URL を閉じてから `nunchi service uninstall` を実行します。新しいバージョンを入れる際は[リリースチェックリスト](docs/release-checklist.md)に従ってください。

## データの保存先
| 内容 | 場所 |
|---|---|
| 設定 | `~/.nunchi/config.toml` |
| タスクと返信 | `~/.nunchi/ledger.db`（Dots のメッセージと接続情報は `~/.nunchi/dots/data` にも保存） |
| 自動起動ログ | `~/.nunchi/logs` |
| ログイン情報とトークン | macOS Keychain の `nunchi` 項目 |

Keychain の項目は macOS の `/usr/bin/security` で作成・読み取りします。Keychain がロック解除されている間は、同じ macOS ユーザーで動く別のプログラムも、このツールを使って確認なしで読み取れます。信頼できないプログラムは別の macOS ユーザーアカウントで実行してください。

`NUNCHI_HOME` に絶対パスを設定すると、`~/.nunchi` の代わりにそのディレクトリを使います。

## さらに詳しく
- 方針とマイルストーン: [plan.md](docs/plan.md)
- ライセンス: [MIT](LICENSE)。流用コードの出典は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) に記載しています。
- ドキュメントへの貢献: `README.md` を基準とします。内容を変更した際は、他の 4 言語の README にも同じ変更を反映してください。
