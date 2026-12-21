# dot-native · 独立进程与目录验收

2026-12-21 · macOS 27.2 · Rust 1.99.1 · `codex-dot`，基线 `f3db171`

`codex-tui` 包显式声明了独立目标 [dot-native](../codex-rs/tui/src/bin/dot-native.rs)。父进程通过 stdin 和 stdout 交换单行 JSON-RPC 2.0 对象，关闭 stdin 结束进程。默认仅提供 N1a 离线握手。`--directory` 启用 N1b 目录能力。两种模式均无需终端或常驻服务。

## N1b 只读目录

以 `dot-native --directory` 启动，指定已存在的独立绝对路径 `CODEX_HOME`。重复握手版本不兼容时返回 `-32602` 并保留上次成功握手的状态。握手仅声明能力，首次有效的 `dot/list` 才加载配置。进程不使用项目配置层，不创建执行环境，关闭自身的插件预取。调用方只能选择启动模式，不能在请求里指定账号、服务地址或凭据。

[目录模块](../codex-rs/tui/src/dot_native.rs)复用官方内嵌 App Server 启动逻辑，保留句柄到 EOF。每次列目录都调用 `Client::connect` 核对本地登录和 App Server 身份，随后由 `Client::catalog` 完成分页、过滤和主标记识别。旧版目录完全省略主标记时，官方实现还会尝试读取 `/tbo/primary`。最后复查本地登录。只投影四个字段，不打开私聊、取最新消息或启动实时订阅。

[N1b 输入](../codex-rs/tui/tests/fixtures/dot-native/n1b.jsonl)对应的合成成功响应如下。

```jsonl
{"jsonrpc":"2.0","id":1,"result":{"protocol_version":1,"mode":"directory","capabilities":["dot/list"]}}
{"jsonrpc":"2.0","id":"list","result":{"items":[{"dot_id":"one","display_name":"Primary","is_primary":true,"is_shared":false},{"dot_id":"two","display_name":"Shared","is_primary":false,"is_shared":true}]}}
```

| 代码 | 条件 |
| --- | --- |
| `-32002` | 目录模式尚未成功握手 |
| `-32010` | 缺少显式 Home、配置加载失败或内嵌服务不可用 |
| `-32011` | 未登录或缺少支持的本地 ChatGPT 登录 |
| `-32012` | 两端登录身份不一致，或请求期间登录发生变化 |
| `-32013` | 服务返回 HTTP 401 |
| `-32014` | 其他核对、网络或目录解析失败 |

失败不返回部分目录、原始响应或账号信息。共享传输层将已有的三处登录错误改成带类型的错误，保留官方显示文案和原判断条件。

## 复现

在 WorkSSD 的独立 shell 中使用现有工具链。测试进程会另建空目录并清空继承的环境变量。

```sh
(
  set -e
  cd /Volumes/WorkSSD/projects/codex/codex
  source ../runtime/env.sh
  scratch=$(mktemp -d "$CODEX_DOT_RUNTIME/tmp/dot-native.XXXXXXXX")
  trap 'rm -rf -- "$scratch"' EXIT
  export HOME="$scratch/user" CODEX_HOME="$scratch/home" XDG_CACHE_HOME="$scratch/cache" TMPDIR="$scratch/t/"
  mkdir -p "$HOME" "$CODEX_HOME" "$XDG_CACHE_HOME" "$TMPDIR"
  python3 -IB .github/scripts/verify_cargo_workspace_manifests.py
  cd codex-rs
  cargo build --locked -p codex-tui --bin dot-native
  just test -p codex-tui --locked -E 'test(dot_native::)'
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

## N1b 验收范围

在上面的独立 shell 中，进入 `codex-rs` 后可分别运行以下命令。首条只跑 Native 和 Dot 相关测试。完整 TUI 回归还需要编译官方 CLI 和状态栏测试使用的 stdio 服务，并使用支持颜色的终端环境。

```sh
just test -p codex-tui --locked -E 'test(dot_native::) | test(app::dots::) | test(dot::)'
cargo build --locked -p codex-cli --bin codex
cargo build --locked -p codex-rmcp-client --bin test_stdio_server
unset NO_COLOR
TERM=xterm-256color COLORTERM=truecolor just test -p codex-tui --locked
```

- 重复握手修复后 92/92 通过，包括 7 项进程测试、1 项本地账号与内嵌服务身份不符测试、84 项官方 Dot 回归。身份不符使用两个临时 Home，核对失败时没有访问目录或消息接口。
- 重复握手修复前的完整 `codex-tui` 首轮有 4 项光标颜色测试和 1 项状态栏测试失败。使用上述终端环境、补建 `test_stdio_server` 后全量复跑，7257 项通过、10 项跳过、0 项失败。没有更新原版快照。
- 目录成功时得到两项，顺序和主标记符合夹具。模拟账号检查走本地 Codex API 时使用 `/api/codex/accounts/check`，使用 `/backend-api` 基址时走 `/wham/accounts/check`。后者在只允许回环连接的独立沙箱里实测为账号检查 1 次、目录 GET 2 次。没有插件预取、打开私聊、消息读取、订阅或编程请求。
- 沙箱另测第二页返回 401 和第二页返回前移除临时登录文件。分别得到 `-32013` 和 `-32012`，均未泄漏第一页。未登录返回 `-32011`，HTTP 请求 0 次。正常 EOF 退出 0，stderr 为空。
- 同一进程内连续列目录两次，合计账号检查 1 次、目录 GET 4 次。随后移除临时登录文件，下一次列目录返回 `-32011`，`dot/open` 和 `dot/send` 返回 `-32601`，均无新增网络请求。以上额外沙箱检查为当次实测记录。
- 官方入口对照使用下文的 PTY 脚本。与全量测试并行时，首次对照的插件推荐请求计数相差 1 次，Dot 请求和输出一致。单独重跑后所有路径和计数一致。CLI 的 Mach-O UUID 为 `15EDE26A-83C0-330B-AE87-D6EBD101FC9D`。
- 未使用真实凭据或真实 Dot 房间。未验收账号续期、消息、附件、Pi 或 Orca。

本机 `runtime/bin/dot-native` 为已验证的 N1b 开发版，Mach-O UUID 为 `4A5D6AB7-CE45-32C7-A31F-319C92C8500F`。关闭 stdin 并等待退出后，可直接使用 `runtime/bin/dot-native-n1a` 回到离线版。未替换 `runtime/bin/codex-dev` 或 `runtime/bin/codex-dot`。

## N1a 实测结果 · 8276ca4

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
