# 安装、更新与卸载

[English](install.md) | [한국어](install.ko.md) | 简体中文 | [日本語](install.ja.md) | [Español](install.es.md)

基本安装命令见 [README](../README.zh-CN.md#安装)。

## 选项

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.3 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

## 校验范围与局限

如果下载文件的 SHA-256 与同一发布中的 `SHA256SUMS` 不一致，脚本会拒绝安装。这能拦住传输损坏，但如果整个发布连同校验文件一起被篡改，脚本无法察觉，也不会校验安装脚本本身。通过 `curl` 下载的文件不会带有 macOS 的隔离（quarantine）标记，首次运行时系统不会做额外检查，因此校验和与下方的构建来源证明很重要。

若想确认压缩包确实由本仓库的发布工作流构建，请改用 [GitHub CLI](https://cli.github.com) 下载并验证后再手动解压。验证需要登录 GitHub，首次使用请先运行一次 `gh auth login`。请把最后一行的 `v0.3.3` 改为实际下载的版本。通过浏览器下载时，macOS 可能会以未签名为由阻止运行。Intel Mac 请把文件名中的 `aarch64` 改为 `x86_64`。

```bash
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.3
```

这项验证不代表代码绝对安全，只说明二进制文件是在哪里、由哪个提交构建出来的。

## 更新

先用 `nunchi --version` 查看当前版本，然后按对应的部分操作。两部分最后都要执行“安装新版本”。

### 从 0.2.0 或更早版本更新

0.3.0 及更新版本会在守护进程首次启动时升级历史数据库，之后早于 0.3.0 的版本将无法再打开它。请先让进行中的任务完成，然后备份：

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

如果没有显示 `backup ok`，请到此为止，不要更新。该命令不会覆盖已有的备份。如果 `ledger-before-0.3.0.db` 已经存在，请保留它：0.3.0 或更新版本一旦启动过，它就是唯一的回退途径。只有在 0.3.0 及更新版本尚未启动过时才重新备份：先把之前的文件移到安全的地方，再重新运行命令。

如需回到原来的版本，请按照[发布检查清单](release-checklist.md#예전-버전으로-되돌리기)（韩语）操作。如果某一步的结果与说明不符，不要启动任何程序，转到该文档的[放弃回退](release-checklist.md#그만두기)部分。简要步骤：

1. 记下当前开放的公开地址并将其关闭，然后停止守护进程和服务（使用自动启动时，运行 `nunchi service uninstall`）。
2. 在数据文件夹中运行 `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`。只有先显示 `ok`、再显示 0.2.0 对应的 `7`（0.1.0 的数字更小），并且 `ls -l` 显示的日期正是你想回到的时间，才能继续。
3. 把 `ledger.db`、`ledger.db-wal` 和 `ledger.db-shm` 移出该文件夹，将备份复制为 `ledger.db`，用 `NUNCHI_VERSION` 安装原来的版本，并按以前的方式启动。
4. 用 `nunchi --version` 和 `nunchi ask --wait echo "hello"` 检查，并从助手中删除为请求功能添加的说明。然后只重新打开之前开放的公开地址，并试一个无害的任务。

备份之后的记录会全部丢失，备份时未完成的 inbox 任务可能会再次下发。

### 从 0.3.0 或 0.3.1 更新

历史记录已经是 0.3.3 使用的格式（账本 schema 8），因此不需要备份。不要运行上面的备份命令：它会有意拒绝这个账本。直接安装新版本即可。

如需回退，重新安装之前使用的版本，并按更新后的同样方式重启。下面的命令用于 0.3.1；如果之前用的是 0.3.0，请改成该版本号。账本保持原样。如果安装在自定义目录，这里也要用 `NUNCHI_INSTALL_DIR` 指定该目录。

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.1 sh
```

### 安装新版本

**如果使用 Dots 的官方通道，并且从 0.3.1 或更早版本更新，** 需要重建一次桥接程序的 Python 环境。运行安装命令之后，先完成 [dots.md](providers/dots.md) 第 3 节（韩语）“이미 있는 가상환경 다시 만들기”的第 1 至 3 步，再按下文重启，最后完成第 4 步的其余部分和第 5 步。此时桥接程序已经启动，请跳过第 4 步中的启动操作。如果先重启，nunchi 可能会因为版本未经测试而拒绝启动桥接程序，并说明原因。

重新运行安装命令即可。重启守护进程会使进行中的任务失败（官方 Pickle 和 Duet inbox 中的任务除外），请先让它们完成。如果已安装版本比最新发布更新，脚本会保留现有版本并提示。若执意降级，请设置 `NUNCHI_VERSION`。旧版本可能无法打开新版本写入的历史记录。更新后请重启在终端启动的守护进程、服务和 MCP 客户端；如果使用了 launchd 自动启动，需要把在用的官方通道助手全部写上，重新运行 `nunchi service install <助手列表>` 才会切换到新版本。

## 卸载

如果开启了自动启动，先关闭公网地址再运行 `nunchi service uninstall`（如果指定过 `NUNCHI_HOME`，请使用相同的值）。然后执行：

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

该命令会删除二进制文件和脚本添加的 `PATH` 代码块。如果安装目录中还有其他文件，代码块会保留，脚本会说明如何手动删除。如果安装到了其他目录，请在 `sh` 前用 `NUNCHI_INSTALL_DIR` 指定该目录。配置、历史记录（`~/.nunchi`）和 Keychain 中的登录信息会保留。
