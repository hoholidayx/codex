# Codex Dot 本机运维

适用于 macOS arm64 上的个人分支 `codex-dot` 和本机 pi-dots Server。Codex TUI 负责登录、房间、同步和收发，Hook 通过两个 Unix socket 接入 Server。仅使用本机 API 时无需 Pi、Orca 或 VPS Bridge。协议和回环测试见 [Dot TUI Hook](dot-hook.md)。

**2026-12-23 核对**　8787 已启用 N4g 托管模式。pi-dots Server `1c83f82` 配合 Codex `e0856a3`，真实主房间 Chat 和原生图片收发通过。保留托管 TUI，未配置开机自启。恢复服务时按下方托管步骤指定 `DOTS_TUI_ROOT`。

## 先判断是否需要操作

在 pi-dots 仓库使用 Node 24（验收版本 24.22.3）。以下检查不打开房间、不发消息。示例使用默认端口，改过 `DOTS_HTTP_PORT` 时，管理命令、探测地址和日志目录要使用同一个端口。

```sh
cd /Volumes/WorkSSD/projects/pi/pi_extensions/pi-dots
npm run --silent dots:http -- status
lsof -nP -iTCP:8787 -sTCP:LISTEN
curl -fsS --max-time 3 http://127.0.0.1:8787/health
```

| 结果 | 下一步 |
| --- | --- |
| `stopped`，无监听 | 需要使用时启动 Server |
| `waiting` | Server 在等前台房间。检查 TUI 是否已登录、工作目录是否已确认、是否已打开 Dot |
| `ready` | 已握手并取得前台房间。核对 TUI 中的目标房间，避免再启动第二份。此状态不保证远端一定回信 |
| `disconnected` | 上一对通道已断开。若只保留 Server，可到此结束。恢复使用时重新取环境并启动 TUI |
| 端口或进程身份不匹配 | 比对监听 PID、启动时间和命令。保留状态文件，先查清占用方 |

状态和日志位于 `~/.local/state/pi-dots/8787/` 下的 `service.json`、`service.log`。管理脚本核对进程归属。排障记录只摘录必要的状态和错误，省略凭据、socket 环境、会话正文和签名链接。

## 手动接入

1. 仅当 Server 已停止时，在 pi-dots 仓库执行下列命令。启动命令退出后重新检查 PID、监听和健康状态。已有 Server 可直接进入第 2 步。

```sh
env -u DOTS_TUI_ROOT npm run dots:http -- start
npm run --silent dots:http -- status
```

2. 在独立交互终端运行下列命令。先确认 WorkSSD 已挂载，`runtime/target/debug/codex` 是通过离线对照的 Hook 构建。每次连接从本机管理脚本重新获取环境，变量只在子 shell 内有效。该环境允许发送和取图，同一对 socket 只交给一个 TUI。

```sh
(
  set -e
  root=/Volumes/WorkSSD/projects/codex
  cd /Volumes/WorkSSD/projects/pi/pi_extensions/pi-dots
  unset CODEX_DOT_OPEN_PRIMARY DOTS_TUI_ROOT
  hooks=$(npm run --silent dots:http -- env)
  eval "$hooks"
  cd "$root/codex"
  CODEX_HOME="$root/runtime/home" XDG_CACHE_HOME="$root/runtime/cache" \
    "$root/runtime/target/debug/codex" --no-daemon --enable tui_dots
)
```

3. 在 TUI 处理登录或首次目录确认，用 `/dot` 打开主房间。开房沿用官方同步和已读行为，同一账号的其他客户端也能看到远端会话。另一个终端检查 `/health` 为 `ready`。需要 Pi 单聊时，在目标会话执行 `/dots bind`。
4. 维护前先在已绑定会话执行 `/dots unbind`。若只保留 Server，退出手动 TUI，确认进程结束和状态变为 `disconnected`。停放房间也会释放绑定。重新接入后按需重新绑定，空窗期来信不补投。

## 构建与版本核对

WorkSSD 上 `codex/` 放源码，旁边的 `runtime/` 放工具链、构建产物和本机数据。新克隆需另行准备 `runtime/env.sh` 和工具链。按 [macOS 离线复现](dot-hook.md#macos-离线复现) 在子 shell 中构建、跑 Dot 测试和 PTY 对照，覆盖普通收发、下载及上传。升级前后记录源码提交、工作树状态和实际使用的二进制 UUID。

```sh
cd /Volumes/WorkSSD/projects/codex/codex
git rev-parse --short HEAD
git status --short
dwarfdump --uuid ../runtime/target/debug/codex
```

- `runtime/target/debug/codex` 会被重新链接覆盖。`--version` 无法区分这些开发构建。需要临时图交接时，选含 `536a4b5` 的版本并验证 `message.send.paste`。
- `runtime/bin/codex-dot` 调用原版对照 `codex-dev`，用于手动诊断官方流程。它与上述手动接入、下方托管共用 WorkSSD 的 `runtime/home` 和 `runtime/cache`，按次运行。系统 `~/.codex`、ChatGPT 内置客户端和全局 PATH 保持原样。

## N4g 托管模式

Codex 需要支持 `CODEX_DOT_OPEN_PRIMARY=1` 且离线 `--primary` 对照通过，pi-dots 需要支持 `DOTS_TUI_ROOT`。使用旧版任一组件时继续手动接入。

先在可见终端完成登录及目录确认并退出。确认旧 Server、Expect 和 TUI 已退出后，才可在 Codex 仓库根目录安装已核对的候选构建，随后启动托管。

```sh
(
  set -e
  cd /Volumes/WorkSSD/projects/codex/codex
  install -m 755 ../runtime/target/debug/codex ../runtime/bin/codex-dot-managed
  dwarfdump --uuid ../runtime/bin/codex-dot-managed
  cd /Volumes/WorkSSD/projects/pi/pi_extensions/pi-dots
  DOTS_TUI_ROOT=/Volumes/WorkSSD/projects/codex npm run dots:http -- start
  npm run --silent dots:http -- status
)
```

Server 通过 `/usr/bin/expect` 分配 PTY，给子进程设置自动开主房间的变量。状态中的 `pty` 是 Expect PID。新启动时等本机 Hook 控制握手，远端开房另看 `ready`。重复 `start` 保留现有模式，TUI 退出后不会自动拉起。

## 故障处理与回退

- **Orca 会话结束后 8787 停止监听**　旧版 Server 和托管 TUI 会继承 Orca 的进程树标记，`nohup` 和独立进程组仍可能被一并回收。[pi-dots `34c7aed`](https://github.com/hoholidayx/pi-dots/commit/34c7aed797d8f48a0924714bf2d76f987e761232) 在新建后台 Server 时移除 `ORCA_PROVIDER_TREE`。若 `status` 显示 `stopped`，按上方托管命令启动。待发起会话结束后，在独立终端复查 PID、PTY 和 `/health`。正在运行的旧进程不会因更新脚本改变环境。
- **托管启动失败**　TUI 在握手前退出或约 5 秒仍未握手，管理命令报错并关闭本次服务。检查日志、可执行文件、工作目录和 UUID。若握手成功但一直 `waiting`，停掉托管后回到手动模式处理交互提示。
- **断线或请求超时**　重新取环境接入。已交给 TUI 的请求可能已送达，先在房间核实再决定是否重发。Server 重启后用新 HTTP 连接探测。
- **切换模式或回退**　在原 pi-dots 版本中记录 PID、PTY 和子进程，再执行停止。若 PTY 退出超时，`stop` 或 `restart` 会报错，状态文件保留到 Expect 退出。此时即使端口空闲也要等待旧进程退出，管理脚本会拒绝重复启动。

```sh
cd /Volumes/WorkSSD/projects/pi/pi_extensions/pi-dots
npm run --silent dots:http -- status
ps -axo pid,ppid,stat,tty,comm | grep -E '/usr/bin/expect|/runtime/(bin/codex-dot-managed|target/debug/codex)'
npm run dots:http -- stop
npm run --silent dots:http -- status
lsof -nP -iTCP:8787 -sTCP:LISTEN
ps -axo pid,ppid,stat,tty,comm | grep -E '/usr/bin/expect|/runtime/(bin/codex-dot-managed|target/debug/codex)'
```

确认旧 PID 和对应的 Expect、Codex 都已退出，端口无监听。仍有残留时先按启动时间、父子关系和路径核对归属，暂停下一次启动。仅回退托管时，按手动接入步骤启动即可。需要回退 Hook 代码时，在干净工作树重新构建已验收的版本，完成离线对照后再接入。
