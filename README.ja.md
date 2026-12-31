[English](README.md) | [한국어](README.ko.md) | [简体中文](README.zh-CN.md) | 日本語 | [Español](README.es.md)

![5 組の目が 1 枚のタスク券をそっと見ているイラストと nunchi（눈치）の文字](docs/assets/hero.png)

# nunchi

[![CI](https://github.com/Just-Simple0/nunchi/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Just-Simple0/nunchi/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Just-Simple0/nunchi)](https://github.com/Just-Simple0/nunchi/releases/latest)
[![License: MIT](https://img.shields.io/github/license/Just-Simple0/nunchi)](LICENSE)

すでに使っている AI アシスタントへ 1 か所から作業を依頼し、結果を受け取るための macOS 向けハブです。Pickle（pickle.com）、Meta の Muse、OpenAI の Dots、Anthropic の Claude Duet に対応しています。
ターミナル、ローカルの Web ダッシュボード、Claude Code などの MCP クライアントから操作できます。
名前の nunchi（눈치）は、韓国語で場の空気を静かに読む感覚を意味します。
nunchi は独立したプロジェクトです。これらのアシスタントの提供元とは提携しておらず、公認も受けていません。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/dashboard-en-dark.png">
  <img src="docs/assets/dashboard-en-light.png" alt="nunchi のダッシュボード。Jeju trip というルームで dots と muse が返信し、pickle はまだ作業中" width="800">
</picture>

1 つのルームで複数のアシスタントに依頼できます。画面の会話はサンプルデータです。

- **できること:** 各アシスタントにタスクを送り、返信や進捗をこの Mac のローカルデータベースに記録します。
- **しないこと:** 独自の AI アシスタントは作りません。決済や送信、通話などの承認に、あなたの代わりに答えることもありません。承認は各アシスタントの公式アプリで本人が行います。

## 仕組み

```mermaid
flowchart TD
  you["ターミナル、ダッシュボード<br>MCP クライアント"] -->|タスク| hub["Mac 上の<br>nunchi デーモン"]
  hub -->|タスク| assistants["Pickle, Muse<br>Dots, Duet"]
  assistants -->|返信| hub
  hub --- history[("ローカル履歴")]
```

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

オプション、ダウンロードの検証、アップデート、元に戻す手順、アンインストールは [install.ja.md](docs/install.ja.md) にあります。**0.2.0 以前からアップデートする場合は、必ず先にバックアップしてください。** アップデート後は、0.3.0 より前のバージョンで履歴を開けません。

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

スクリプト向けの終了コードと安全な再試行は [usage.ja.md](docs/usage.ja.md) にあります。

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

文字数の上限、タイムアウト、安全な再試行は [usage.ja.md](docs/usage.ja.md#mcp-の上限とタイムアウト) にあります。

## Web ダッシュボード
デーモンが動いている状態でターミナルから起動します。

```bash
nunchi web
```

1 回限りのログイン URL が表示され、この Mac のデフォルトブラウザでダッシュボードが開きます。ログインすると URL は使用済みになります。別のブラウザを使うには、`Ctrl-C` で停止し、`nunchi web --no-open` を実行して、新しい URL をそのブラウザで開いてください。SSH 接続時は自動で開きません。ブラウザが開かない場合は、10 分以内にターミナルに表示された URL をこの Mac で開いてください。

チャット、タスク一覧、承認ボックス、検索が使えます。詳しくは [web.md](docs/web.md) を参照してください。画面表示はブラウザの言語に応じて韓国語か英語になります。`nunchi web --lang ko` または `nunchi web --lang en` で指定できます。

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

2026年12月31日に、0.3.0 で実際のアカウントを使って確認しました。Pickle と Duet が Dots 宛てに1件ずつ依頼を出しました。ユーザーがダッシュボードから2件とも届け、それぞれのアシスタントが自分の依頼に対する Dots の返信を読みました。Dots 以外を宛先にした場合は、まだ実際のアカウントで試していません。同じ日の別の確認では、Duet は依頼を出したあと、ユーザーがダッシュボードで届けるのを待っていると知らせました。試したのは一度だけなので、いつも知らせてくれるとは限りません。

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
- 貢献する: [CONTRIBUTING.md](CONTRIBUTING.md)（英語）
- セキュリティ問題の報告: [SECURITY.md](SECURITY.md)（英語）
