# dot-native · 独立进程、目录与只读房间

2026-12-21 · macOS 27.2 · Rust 1.99.1 · `codex-dot`，基线 `f3db171`

`codex-tui` 包显式声明了独立目标 [dot-native](../codex-rs/tui/src/bin/dot-native.rs)。父进程通过 stdin 和 stdout 交换单行 JSON-RPC 2.0 对象，关闭 stdin 结束进程。默认仅提供 N1a 离线握手。`--directory` 启用 N1b 目录能力，`--read-only` 增加 N2a 只读房间。三种模式均无需终端或常驻服务。

## N2a 只读房间

显式设置独立的绝对路径 `CODEX_HOME`，启动 `dot-native --read-only`。沿用 v1 握手，返回 `mode: "read_only"`。握手与列目录均不打开房间。以下为协议示意，离线验收使用下文的自动化回放。第 2 行返回的 `view_id` 需填入后续请求。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1}}
{"jsonrpc":"2.0","id":2,"method":"dot/open","params":{"primary":true}}
{"jsonrpc":"2.0","id":3,"method":"dot/snapshot","params":{"view_id":"<view_id>"}}
{"jsonrpc":"2.0","id":4,"method":"dot/history","params":{"view_id":"<view_id>"}}
{"jsonrpc":"2.0","id":5,"method":"dot/close","params":{"view_id":"<view_id>"}}
```

| 操作 | 消费规则 |
| --- | --- |
| `dot/open` | 选择 `{"primary":true}` 或 `{"dot_id":"dot"}`。先确认消息订阅，再由官方 `Client::snapshot` 校验成员并读取首屏。订阅期间缓冲的消息在首屏响应之后处理。初始 `revision` 为 1 |
| `dot/snapshot` | 请求返回当前已合并的本地视图，`source=current`。遇到不完整推送、变更或房间刷新提示时，重新取最新页并合并，通过同名通知返回 `source=recovery`。待确认期间，最新页合并后消息未变则不发通知、不推进版本。不自动向前翻页 |
| `dot/history` | 只在有旧页时读取一页，返回合并后的完整视图，`source=history`。无旧页时不请求网络、不增加版本。以 `has_more` 判断是否还可翻页 |
| `dot/message` | 完整实时新增通过 `source=live`、`op=upsert` 通知。按消息 ID 合并，不按正文去重。用 `sender=self` 和 `sender=dot` 区分已确认的双方消息。文件仅投影元数据 |
| `dot/close` | 释放订阅后返回 `closed=true`。订阅断开或实时校验失败时，服务端也会发送带 `error` 的关闭通知。下一次显式打开产生新视图 |

快照含 `view_id`、`room_id`、`dot_id`、`revision`、`source`、`has_more` 和按时间排列的 `messages`。首屏为 `source=initial`。快照替换当前视图，只有实时通知作为增量。N2a 只处理一个活动视图。无效选择返回 `-32602`，房间不可用为 `-32020`，过期视图为 `-32021`，已打开时再次打开为 `-32022`，订阅不可用为 `-32023`。断线自动恢复、针对历史的编辑删除同步与可见性上报留到 N2b。

[只读视图](../codex-rs/tui/src/app/dots/native.rs)和 TUI 共享 `Room` 的构造、版本合并、历史回填和成员过滤。[共享同步逻辑](../codex-rs/tui/src/app/dots/sync.rs)判断完整新增、重放与需要回读的消息。对带可解析 ID 和时间的新消息提示，`RoomSync.announced` 保留首次收到的时间。若首轮回读落后，Native 每隔 5 秒再核对最新页，直至消息合入、视图释放或达到官方 180 秒期限。回读得到的消息随恢复快照交付，不另发实时提醒。缺少可识别消息信息的刷新仅触发一次核对。超期、已移出最新页的缺口留给后续恢复机制处理。

[消息订阅](../codex-rs/tui/src/dot/live.rs)沿用官方 WebSocket 连接握手（含 `foreground`），仅订阅消息主题，不申请房间活动租约。只读订阅断开即结束后台读取，即使已有翻页请求尚未返回也不会再次建连。主循环完成当前请求后发送关闭通知。官方 TUI 保留活动租约和断线重连。打开共享 Dot 时官方客户端会 POST 到 `/messaging/dots/{id}/dm` 获取或建立本人私聊。只读范围不包含发送消息、已读上报或下载附件。

### N2a 单段回放

在下文的隔离环境进入 `codex-rs` 后执行。测试启动真实 stdio 进程，用同一回环端口提供 HTTP 与 WebSocket 升级，满足官方客户端对本机明文 WebSocket 地址的校验。只使用临时 Home 中的合成账号。

```sh
just test -p codex-tui --locked -E 'test(dot_native_room::)'
just test -p codex-tui --locked -E 'test(dot_native_room::) | test(dot_native::) | test(app::dots::) | test(dot::)'
```

[回放入口](../codex-rs/tui/tests/suite/dot_native_room.rs)和[合成房间](../codex-rs/tui/tests/fixtures/dot-native/n2a.json)分别覆盖主 Dot 与指定共享 Dot。HTTP 首屏在 WebSocket 发出 m2、m3 后才返回。预期首屏只有 m1、m2，实时通知只有 m3，重放 m3 不增加版本。主动翻页后得到 m0 至 m3，重复请求不再读旧页。关闭后旧视图请求失败，迟到的 m4 不再输出。

主 Dot 和共享 Dot 的正常回放各只读 1 次首屏和 1 次旧页，合并后保留正文相同的 m2、m3。第三方消息和本地待发回显均不可见。打开指定共享 Dot 有 1 次私聊解析 POST，主 Dot 为 0 次。发信、已读上报、房间活动租约和附件下载均为 0 次。本次重新链接的 CLI（`DCE27B77-6C0D-3E17-8DB6-A86CDE8147ED`）与原版同时段对照时，Dot 请求计数一致。首次与完整测试并行运行时，插件已安装列表和建议请求分别为 24 对 19、2 对 1，严格断言失败。测试结束后单独运行未修改的 PTY 脚本，两端均为 24 和 2，全部计数、输出及进程对照通过（`MATCH`）。

新增的两条主 Dot 回放复现了修复前的遗漏和额外连接。修复前，延迟消息在 9 秒内未补齐，慢翻页期间第 5 秒出现第二次建连。修复后按以下条件验收。

- `delayed_add_recovers_without_another_push` 去掉 m3 的 `updated_at`，让第一次回读仍缺 m3。无需第二次推送，首屏加两次核对共 3 次消息读取。客户端只收到一次恢复快照，版本为 2，包含 m1、m2、m3。接下来 6 秒无额外读取或通知。
- `disconnect_during_history_does_not_reconnect` 在翻页中断开 WebSocket，延迟 HTTP 响应 6 秒。地址请求和连接均只有 1 次。旧页返回后收到 `-32023` 关闭通知，旧视图请求返回 `-32021`。

另在仅允许回环连接的 macOS 沙箱中验证了刷新通知、关闭重开、拒绝过期关闭请求和登录失效。移除模拟登录文件后，新推送没有泄漏内容，收到 `-32012` 的关闭通知。该检查为一次性实测，未使用真实房间、Pi 或 Orca。

本轮房间回放 4/4、含回放的 Dot 专项 96/96 通过。`just test -p codex-tui --locked` 完整运行 7262 项通过、10 项跳过。另在回环沙箱验证了待确认期间收到完整推送或主动关闭视图，均未发生下一次定时读取。构建时 macOS 链接器提示调试产物的 `__eh_frame` 超过 16 MiB，可能影响异常展开性能。独立开发版位于 `runtime/bin/dot-native`，Mach-O UUID 为 `1D79D8FD-2EAB-3D11-951A-DB39126923FF`。回退时关闭当前进程，指定下文的 N1b 程序并使用 `--directory`。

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
  # 短路径给 macOS 上的 Unix 套接字文件名留出空间。
  scratch=$(mktemp -d /Volumes/WorkSSD/projects/codex/.tXXXXXX)
  trap 'rm -rf -- "$scratch"' EXIT
  export HOME="$scratch/user" CODEX_HOME="$scratch/home" XDG_CACHE_HOME="$scratch/cache" TMPDIR="$scratch/"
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

本机保留的 N1b 开发版为 `runtime/bin/dot-native-n1b`，Mach-O UUID 为 `4A5D6AB7-CE45-32C7-A31F-319C92C8500F`。关闭 stdin 并等待退出后，也可使用 `runtime/bin/dot-native-n1a` 回到离线版。未替换 `runtime/bin/codex-dev` 或 `runtime/bin/codex-dot`。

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
