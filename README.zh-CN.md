[English](README.md) | [한국어](README.ko.md) | 简体中文 | [日本語](README.ja.md) | [Español](README.es.md)

![五双眼睛悄悄看着一张任务券，下方是 nunchi（눈치）字样](docs/assets/hero.png)

# nunchi

一个面向 macOS 的中心工具，用来把任务统一交给已在使用的 AI 助手并收回结果。支持 Pickle（pickle.com）、Meta 的 Muse、OpenAI 的 Dots 和 Anthropic 的 Claude Duet。
可以通过终端、本地网页控制台，或 Claude Code 等 MCP 客户端操作。
名字 nunchi（눈치）源自韩语，意思是安静地察言观色。
nunchi 是独立项目，与这些助手的开发方没有关联，也未获得其认可。

- **做什么：** 把任务发给各个助手，并将回复和进度记录在这台 Mac 的本地数据库中。
- **不做什么：** 不自建 AI 助手，也不会替你回复付款、发送消息或通话等审批请求。审批必须由你本人在对应助手的官方应用中完成。

## 使用前须知
- **服务条款风险：** Muse 的非官方通道属于 Meta 条款禁止的自动化访问，可能导致账号受限或封禁。Pickle 的非官方通道同样违反其条款，且自 2026-12-19 起已封锁新登录。只有在愿意自行承担账号风险时再使用非官方通道。
- **回复不可信：** 助手返回的回复和历史记录都属于不可信数据，不要将其当作指令直接执行。
- **公网地址：** Pickle、Duet、Dots 的官方通道需要把这台 Mac 上的特定路径暴露到公网。开启和关闭由你自行操作。
- **本地记录：** 任务内容与回复均以明文保存。虽然文件仅当前 macOS 用户可读，但通过 MCP 连接到 nunchi 的智能体可以读取历史并向助手派发任务。使用 Slack 通道时，任务和回复也会留在 Slack 中，频道成员可见。在 Muse 和 Pickle 的非官方通道下，发任务前应用里积压的助手消息只记录条数；但从发出任务到等待回复期间在应用内的对话可能一并保存，nunchi 检查时处于打开状态的审批卡片问题与选项也会被保存（[#67](https://github.com/Just-Simple0/nunchi/issues/67)）。
- **适用范围：** 仅面向单人使用的 macOS。发布包和自行编译的二进制文件均未经 Apple 官方签名和公证。

## 安装
### 安装脚本
从 [Releases](https://github.com/Just-Simple0/nunchi/releases) 下载面向 macOS 11 及以上版本构建的二进制文件，并安装到 `~/.local/bin/nunchi`。如果发布页还没有公开版本，请使用下方的源码编译方式。脚本的提示信息会根据终端语言显示为韩语或英语（默认为英语）。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
```

脚本不需要管理员权限，也不会修改 `~/.nunchi`。如果安装目录不在 `PATH` 中，脚本会在 shell 启动文件（zsh：如果已导出 `ZDOTDIR` 变量，则为其中的 `.zshrc`，否则为 `~/.zshrc`；bash 为 `~/.bash_profile`、`~/.bash_login` 或 `~/.profile`）中添加一个以 `# >>> nunchi >>>` 标记的代码块，之后请打开新的终端。其他 shell 只会显示需要添加的那一行。如果不希望脚本修改 shell 文件，请设置 `NUNCHI_NO_MODIFY_PATH=1`。这些选项放在 `sh` 前面。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.0 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

**校验范围与局限：** 如果下载文件的 SHA-256 与同一发布中的 `SHA256SUMS` 不一致，脚本会拒绝安装。这能拦住传输损坏，但如果整个发布连同校验文件一起被篡改，脚本无法察觉，也不会校验安装脚本本身。通过 `curl` 下载的文件不会带有 macOS 的隔离（quarantine）标记，首次运行时系统不会做额外检查，因此校验和与下方的构建来源证明很重要。

若想确认压缩包确实由本仓库的发布工作流构建，请改用 [GitHub CLI](https://cli.github.com) 下载并验证后再手动解压。验证需要登录 GitHub。通过浏览器下载时，macOS 可能会以未签名为由阻止运行。Intel Mac 请把文件名中的 `aarch64` 改为 `x86_64`。

```bash
gh auth login   # 仅首次需要
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.0   # 替换为实际下载的版本
```

这项验证不代表代码绝对安全，只说明二进制文件是在哪里、由哪个提交构建出来的。

**更新：** 0.3.0 会在守护进程首次启动时升级历史数据库，之后旧版本将无法再打开它。请先让进行中的任务完成，然后备份：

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

如果没有显示 `backup ok`，请到此为止，不要更新。该命令不会覆盖已有的备份。如果 `ledger-before-0.3.0.db` 已经存在，请保留它：0.3.0 一旦启动过，它就是唯一的回退途径。只有在 0.3.0 尚未启动过时才重新备份：先把之前的文件移到安全的地方，再重新运行命令。

如需回到原来的版本，请按照[发布检查清单](docs/release-checklist.md#예전-버전으로-되돌리기)（韩语）操作。如果某一步的结果与说明不符，不要启动任何程序，转到该文档的[放弃回退](docs/release-checklist.md#그만두기)部分。简要步骤：

1. 记下当前开放的公开地址并将其关闭，然后停止守护进程和服务（使用自动启动时，运行 `nunchi service uninstall`）。
2. 在数据文件夹中运行 `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`。只有先显示 `ok`、再显示 0.2.0 对应的 `7`（0.1.0 的数字更小），并且 `ls -l` 显示的日期正是你想回到的时间，才能继续。
3. 把 `ledger.db`、`ledger.db-wal` 和 `ledger.db-shm` 移出该文件夹，将备份复制为 `ledger.db`，用 `NUNCHI_VERSION` 安装原来的版本，并按以前的方式启动。
4. 用 `nunchi --version` 和 `nunchi ask --wait echo "hello"` 检查，并从助手中删除为请求功能添加的说明。然后只重新打开之前开放的公开地址，并试一个无害的任务。

备份之后的记录会全部丢失，备份时未完成的 inbox 任务可能会再次下发。

重启守护进程会使进行中的任务失败，官方 Pickle 和 Duet inbox 中的任务除外。然后重新运行安装命令即可。如果已安装版本比最新发布更新，脚本会保留现有版本并提示。若执意降级，请设置 `NUNCHI_VERSION`。旧版本可能无法打开新版本写入的历史记录。更新后请重启在终端启动的守护进程、服务和 MCP 客户端；如果使用了 launchd 自动启动，需要把在用的官方通道助手全部写上，重新运行 `nunchi service install <助手列表>` 才会切换到新版本。

**卸载：** 如果开启了自动启动，先关闭公网地址再运行 `nunchi service uninstall`（如果指定过 `NUNCHI_HOME`，请使用相同的值）。然后执行：

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

该命令会删除二进制文件和脚本添加的 `PATH` 代码块。如果安装目录中还有其他文件，代码块会保留，脚本会说明如何手动删除。如果安装到了其他目录，请在 `sh` 前用 `NUNCHI_INSTALL_DIR` 指定该目录。配置、历史记录（`~/.nunchi`）和 Keychain 中的登录信息会保留。

### 从源码编译
需要 Rust 1.89 或更高版本。已在 Apple Silicon Mac 上验证。

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --release --locked -p nunchi-cli
```

编译产物位于 `target/release/nunchi`。在下方测试终端以外的地方使用时，请写该文件的完整路径，而不是直接写 `nunchi`。

## 五分钟快速上手
无需任何账号，先用内置的 `echo` 助手试跑。下面使用临时目录，不会影响真实配置。如果是源码编译，请在仓库根目录执行；如果是安装脚本安装，省略第一行。

```bash
export PATH="$PWD/target/release:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon &
```

看到 `nunchi daemon listening` 后，在同一个终端继续执行：

```bash
nunchi agents
nunchi ask --wait echo "你好"
nunchi history --search 你好
kill %1
unset NUNCHI_HOME
```

在脚本里可以根据退出码判断结果。`nunchi ask --wait` 和 `nunchi wait` 遵循同一套规则。

| 退出码 | 含义 |
|---|---|
| 0 | 任务已完成 |
| 1 | 任务失败，或发生守护进程未运行等错误 |
| 2 | 命令用法错误 |
| 3 | 未在等待时间（`--timeout`，默认 60 秒）内结束，包括在助手应用中等待你回复的任务 |

遇到 1 或 3 时，任务可能已被接收。脚本重新派发前，务必先用 `nunchi status <任务 id>`（没有 id 时用 `nunchi history`）确认状态。

### 避免重复派发同一任务
派发时通过 `--idempotency-key` 指定请求标识，就能放心重试。在 MCP 的 `send_task` 中对应字段是 `idempotency_key`。

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "你好"
```

- 用相同的键和相同的文本再次发给同一个助手时，不会重复发送，而是返回已有任务。失败的任务也会原样返回，真要重跑请换新键。即使通道已关闭，已有任务仍会返回。
- 返回已有任务时，CLI 会在标准错误输出提示，MCP 会在响应的 `note` 中说明。这表示本次没有新发送请求，看到的是之前任务的当前状态。
- 用同一个键提交不同文本会报错，且不发送任何内容。
- 未被接收就被拒绝的请求（例如通道已关闭）不消耗该键，之后可以继续使用。
- 键长度为 1 到 128 个不含空格的可打印 ASCII 字符。不同助手的键互不影响。键会原样写入账本，切勿放入密码等敏感信息。
- 退出码与新任务一致：带 `--wait` 时按上表反映返回任务的状态，不带 `--wait` 时无论状态如何都返回 0。

## 连接助手
配置文件在 `~/.nunchi/config.toml`。文件不存在时只启用 `echo`。每个助手选择一条通道，修改配置后重启守护进程；官方通道还需要同时重启对应的 `serve` 服务。使用 `nunchi service` 时，重新运行相同的 `install` 命令即可。修改端口前请先看 [pickle-inbox.md](docs/providers/pickle-inbox.md)，切换到 Slack 前请先看 [slack.md](docs/providers/slack.md)。以下链接的详细文档均为韩语编写。

| 助手 | 通道 | 准备条件 | 回复时机 | 文档 |
|---|---|---|---|---|
| Pickle | 官方（inbox） | 公网地址、定时任务 | 定时任务拉取时（最快每 5 分钟一次）；每日额度用完可能延至次日 | [pickle-inbox.md](docs/providers/pickle-inbox.md) |
| Duet | 官方（inbox） | 公网地址、连接器 | 按你让 Duet 定期检查的计划（也可能更晚），或你主动让它检查时 | [duet.md](docs/providers/duet.md) |
| Dots | 官方（bridge） | 公网地址、Python 3.11+、插件 | 发送后立即通知 Dots，但回复可能需要几分钟；订阅过期后需让 Dots 重新订阅 | [dots.md](docs/providers/dots.md) |
| Muse | 非官方 | 浏览器 Cookie 登录 | 发送后立即开始；简短回复也通常需要约 1 分钟 | [muse.md](docs/providers/muse.md) |
| 全部四个助手 | Slack | Slack 机器人、每个助手独立频道 | @提及时立即响应，或等助手检查频道时 | [slack.md](docs/providers/slack.md) |

Pickle 的非官方通道记录在 [pickle.md](docs/providers/pickle.md)，但目前无法新建登录。

在 Muse 和 Pickle 的非官方通道中，一旦收到疑似账号封禁或警告的信号，nunchi 会自动关闭该通道，需要你在终端手动确认后才能重新开启。如果自 nunchi 上次检查以来，Muse 应用中积压了大量消息，nunchi 可能无法读完，从而漏读其中包含的警告；此时仍会发送任务，并在历史中记录一次 `확인하지 못했을 수 있어`（意为“可能未能检查”）。看到这条提示时，请到 Muse 应用里检查是否有警告。若无法将通道的关闭状态写入账本，nunchi 会在自己的数据目录（默认 `~/.nunchi`）写入标记文件，使关闭状态在守护进程重启后继续生效；只有连标记文件也写入失败（显示 `not persisted`）时，重启才可能清除关闭状态，看到该提示请立刻检查账号。官方通道和 Slack 没有这种自动关闭机制，请直接留意各助手应用内的通知。守护进程运行时，可用 `nunchi route list` 查看通道状态。

## 通过 MCP 使用
在 Claude Code 中按如下方式注册，将路径替换为你本地可执行文件的绝对路径。

```bash
claude mcp add --scope user nunchi -- /path/to/nunchi mcp
```

使用 JSON 配置的客户端可按如下写法添加：

```json
{"mcpServers":{"nunchi":{"command":"/path/to/nunchi","args":["mcp"]}}}
```

共提供 6 个工具：`list_agents`、`send_task`、`get_status`、`get_result`、`get_history`、`list_approvals`。刻意没有提供回复审批的工具。调用工具时守护进程必须处于运行状态。

较长文本只返回前半部分：任务的指令、回复、失败原因各自上限为 20,000 字符，`get_history` 每条记录上限为 2,000 字符。截断后末尾会附带一行 `[truncated]`。要查看完整的回复或失败原因，可在终端执行 `nunchi status <任务 id>`；要连同完整指令一起查看，请打开网页控制台的任务详情页。`list_approvals` 默认返回 20 条、最多 100 条，待审批项排在前面。

如果守护进程超出请求等待时间 8 秒以上仍未响应，工具调用会以错误结束。不过若 `send_task` 在超时前已成功接收任务，会返回任务 id 并提示不要重复发送。如果连任务 id 也没拿到，请用最初的 `idempotency_key` 重试。重新编译后若出现 `restart the daemon` 错误，请用同一编译产物重启守护进程。

## 网页控制台
在守护进程运行时，于终端执行：

```bash
nunchi web
```

命令会输出一个一次性登录地址，在这台 Mac 的浏览器中打开即可。控制台提供聊天、任务列表、审批箱和搜索功能。详见 [web.md](docs/web.md)。界面会根据浏览器语言显示韩语或英语，也可以用 `nunchi web --lang ko` 或 `nunchi web --lang en` 指定。

0.2.0 新增（引号内为英文界面上的标签）：

- **进度视图（“Now”）：** 打开“Tasks”即可看到“Needs attention”“In progress”和“Recently finished”。
- **房间（“Rooms”）：** 按主题归类任务，并为每个房间选择助手。房间只存在于 nunchi 中，不会拆分助手自身应用里的对话。
- **同时派给多个助手：** 在房间里勾选多个助手，每个助手各得到一个任务。
- **转交回复（“Pass on”）：** 先预览将要发送的确切文字，再把已完成的回复交给另一个助手。
- **自动转交（“Automatic mode”）：** 房间按你设定的顺序自动把回复传下去。默认关闭，每次请求默认转交 3 次，最多 10 次。

房间和回复转交只在网页控制台中提供，CLI 和 MCP 没有这些功能。

**自动转交的风险：** 你还没读过的回复会发送给下一个助手所属的公司，下一个助手可能会照做回复中隐藏的指令。nunchi 会标明这是他人的文字，这能降低风险，但无法消除。

## 助手之间的请托
0.3.0 新增：Pickle 和 Duet 可以请另一个助手帮忙。请托会停在 `nunchi web` 的 **Requests** 菜单里，你能看到是谁向谁请托以及全文，然后选择转交或拒绝。在你转交之前什么都不会发出；转交并不代表同意任何付款、发送消息、通话、预订或删除。四个助手都可以接收请托；Dots 和 Muse 暂时还不能发起。

请托功能默认关闭，需要在控制台中按助手逐个开启。开启前请同时更新守护进程和所有 `nunchi inbox serve`，旧版服务不会显示是谁发起的请托。然后添加 [pickle-inbox.md](docs/providers/pickle-inbox.md) 或 [duet.md](docs/providers/duet.md) 中的指示文字。每个助手最多同时有 3 条请托在等待，24 小时内最多发起 10 条，每条最多 20,000 字符，72 小时后过期。

**可以信任到什么程度：**
- 令牌只能说明是哪个连接，不能说明模型的意图。
- 以同一 macOS 用户运行的其他程序也能访问守护进程的套接字。
- 已转交的请托无法撤回；发起请托的助手及其公司可能比你先看到回复。
- nunchi 不发送任何通知。如果助手没有告诉你，你要到下次打开控制台时才会看到。

目前只在临时目录中用本地客户端测试过，还没有用真实的 Pickle 或 Duet 测试。

## 登录时自动启动
将守护进程和官方通道服务注册为 macOS LaunchAgent。请先按各文档准备好助手并写好 `config.toml`，再停掉终端里手动运行的守护进程与服务。命令中只写使用官方通道的助手名称；Muse 运行在守护进程内部，不需要列出。

```bash
nunchi service install pickle duet dots
nunchi service status
```

如需移除，先关闭公网地址，再执行 `nunchi service uninstall`。安装新版本时请参照[发布检查清单](docs/release-checklist.md)。

## 数据存放位置
| 内容 | 位置 |
|---|---|
| 配置 | `~/.nunchi/config.toml` |
| 任务与回复 | `~/.nunchi/ledger.db`（Dots 的消息与连接信息也保存在 `~/.nunchi/dots/data`） |
| 自动启动日志 | `~/.nunchi/logs` |
| 登录凭据与令牌 | macOS Keychain 中的 `nunchi` 条目 |

Keychain 条目通过 macOS 的 `/usr/bin/security` 创建和读取。只要 Keychain 处于解锁状态，同一 macOS 用户下运行的其他程序也可以通过该工具直接读取而无需弹窗确认。请把不受信任的程序放到单独的 macOS 用户账号下运行。

将 `NUNCHI_HOME` 设为绝对路径，即可用该目录替代 `~/.nunchi`。

## 更多信息
- 方向与阶段规划：[plan.md](docs/plan.md)
- 许可证：[MIT](LICENSE)。复用代码的来源说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
- 文档贡献：`README.md` 是基准文档，修改时请同步更新其余四种语言的 README。
