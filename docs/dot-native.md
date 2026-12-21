# dot-native · N1a 离线验收

2026-12-21 · macOS 27.2 · Rust 1.99.1 · `codex-dot`，基线 `f3db171`

`codex-tui` 包显式声明了独立目标 [dot-native](../codex-rs/tui/src/bin/dot-native.rs)。父进程通过 stdin 和 stdout 交换单行 JSON-RPC 2.0 对象，关闭 stdin 结束进程。无需终端、登录或常驻服务。N1a 只实现版本握手，不读取账号、打开房间或发送消息。

## 复现

在 WorkSSD 的独立 shell 中使用现有工具链。测试进程会另建空目录并清空继承的环境变量。

```sh
(
  set -e
  cd /Volumes/WorkSSD/projects/codex/codex
  source ../runtime/env.sh
  scratch=$(mktemp -d "$CODEX_DOT_RUNTIME/tmp/n1a.XXXXXXXX")
  trap 'rm -rf -- "$scratch"' EXIT
  export HOME="$scratch/user" CODEX_HOME="$scratch/home" XDG_CACHE_HOME="$scratch/cache"
  mkdir -p "$HOME" "$CODEX_HOME" "$XDG_CACHE_HOME"
  python3 -IB .github/scripts/verify_cargo_workspace_manifests.py
  cd codex-rs
  cargo build --locked -p codex-tui --bin dot-native
  just test -p codex-tui --locked -E 'test(suite::dot_native::)'
  /usr/bin/sandbox-exec -p '(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)' \
    "$CARGO_TARGET_DIR/debug/dot-native" < tui/tests/fixtures/dot-native/n1a.jsonl
)
```

[两行输入](../codex-rs/tui/tests/fixtures/dot-native/n1a.jsonl)依次调用 `initialize` 和 `dot/send`。预期和实际均为以下两条响应，字段顺序无关。
本机协议使用字符串或有符号 64 位整数作为请求 ID。显式 `null` 原样返回，省略 ID 表示通知。小数和超范围整数返回 `-32600`。

```jsonl
{"jsonrpc":"2.0","id":1,"result":{"protocol_version":1,"mode":"offline","capabilities":[]}}
{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}
```

## 实测结果

- [进程测试](../codex-rs/tui/tests/suite/dot_native.rs)单跑 2/2 通过。stdin 打开期间即可读取响应。坏 JSON 返回 `-32700`，非法信封或 ID 返回 `-32600`，未知方法返回 `-32601`，缺失或不兼容的协议版本返回 `-32602`。无 ID 的有效通知不回包，后续握手成功。
- 在禁止联网、派生进程和写文件的沙箱中，另用空 Home 逐条发送夹具、非法 UTF-8 和异常请求。构建产物和 `runtime/bin/dot-native` 均通过，无额外输出、ANSI、子进程或落盘文件，stderr 为空，EOF 退出码 0。
- 在上述构建环境的 `codex-rs` 下运行 `just test -p codex-tui --locked -E 'test(suite::dot_native::) | test(app::dots::) | test(dot::)'`，86/86 通过，含新增 2 项。未选中其余 7176 项。
- 初次 `cargo build` 复用了缓存的原版 CLI。自检时显式重新链接，文件字节有差异，下文以重新链接后的行为对照为准。该轮 CLI 的 Mach-O UUID 为 `2F8FE6BA-7916-35AA-9946-68F081D9D029`，已安装的 N1a 程序为 `278D0E40-09A2-327B-85EF-2BB0FF70CF15`。

## 官方入口对照

在上面的隔离环境中，从 `codex-rs` 运行下列命令。[模拟服务与 PTY 对照脚本](../scripts/dot_native_compare.py)使用 WorkSSD 虚拟环境中的 `pexpect` 和 `pyte`，仅允许 CLI 回环连接。使用独立临时 Home、合成账号、一个主 Dot 和一条预置消息。分别执行 `--version`、`app-server --listen stdio://` 的初始化，以及 `--no-daemon --no-alt-screen` 下的 `/dot`、`/agents`。该对照独立于 Rust 测试。

```sh
cargo rustc --locked -p codex-cli --bin codex -- -Cdebuginfo=0
python3 -IB ../scripts/dot_native_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex"
```

两版均报告 `codex-cli 0.0.0`，App Server 返回各自的临时 Home，房间显示预置消息，目录显示同一主 Dot。两次按 HTTP 方法和路径汇总的次数一致。每次主 Dot 查询 1 次、目录查询 1 次、房间查询 3 次、消息读取 4 次、WebSocket 升级 1 次、发送消息 0 次。各检查点均未发现子进程或 Native 协议输出。

关闭管道即可停用。原版启动脚本、Home 和官方客户端保持原样。本段未验证真实账号、房间收发、Pi 或 Orca。
