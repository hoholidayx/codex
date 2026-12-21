# Dot TUI Hook · H3a-2

2026-12-21，个人分支 `codex-dot`，上游对照 `f3db171`。仅 Unix 交互式 TUI。用户仍在终端使用 `/dot`、`/agents`。不启动独立的 Dot 协议进程，也不改变 App Server 方法。

## 挂点和边界

[App::handle_dot](../codex-rs/tui/src/app/dots/mod.rs) 消费事件前保留来源，处理完毕后调用 [State::observe](../codex-rs/tui/src/app/dots/hook.rs)。仅当 widget 匹配当前房间，且历史已进入 `Presented` 时发布完整快照。取官方 `Room::is_visible` 的结果。提前返回或处理失败不发布快照。没有第二条订阅、恢复、分页或发送路径。

同文件的 `park_dot` 与 [account.rs](../codex-rs/tui/src/app/dots/account.rs) 的关闭、功能停用和登录状态重置通知 Hook，覆盖不经过上述事件尾部的切换。官方 TUI 决定已读、心跳、后台处理和预览。H2 通道只输出。H3a-1 在既有 Hook 内增加[只读控制通道](../codex-rs/tui/src/app/dots/hook_control.rs)，复用前台展示及失活通知，未增加官方挂点。

H3a-2 在 [Dot 事件枚举](../codex-rs/tui/src/dot/mod.rs) 增加 Unix 专用的 `HookSend`，调试输出仅有事件名。[控制端](../codex-rs/tui/src/app/dots/hook_send.rs) 通过 TUI 的事件发送器提交，`App::handle_dot` 在官方事件循环中派发。沿用手动 `Event::Send` 的 [App::send_dot_message](../codex-rs/tui/src/app/dots/sending.rs) 及其登录核对、发送队列和恢复。没有改动发送器、网络通信、同步决策、终端绘制、Cargo 或 App Server。

## 启用

由本机接收方先在用户私有目录创建 Unix stream 监听 socket，按需给该次 TUI 进程设置绝对路径。未设置或相对路径会关闭对应通道。两项填相同路径时只使用事件通道。接收端负责清理 socket 文件。

| 变量 | 首次连接时机 | 用途 |
| --- | --- | --- |
| `CODEX_DOT_HOOK_SOCKET` | 首次展示前台房间 | H2 事件 v2，只写 |
| `CODEX_DOT_CONTROL_SOCKET` | TUI 构造 Dot 状态时，允许在开房前握手 | 控制 v1，默认只读 |
| `CODEX_DOT_ALLOW_SEND=1` | 与控制通道同时生效 | 允许当前控制端向已展示的前台房间发送纯文字 |

每条连接只尝试一次，失败或断开后 TUI 继续运行，需重新启动实验 TUI 才能重新连接。WorkSSD 上的 `runtime/bin/codex-dot-hook-h3a2` 是直接编译的实验 CLI。使用时明确指定实验 Home 和缓存，否则遵循 Codex 自身的默认目录规则。下面是已有独立登录和接收端时的手动启动示例。真实房间会触发官方联网行为。

```sh
root=/Volumes/WorkSSD/projects/codex/runtime
CODEX_HOME="$root/hook/home" XDG_CACHE_HOME="$root/hook/cache" \
  CODEX_DOT_HOOK_SOCKET="$root/hook/events.sock" \
  CODEX_DOT_CONTROL_SOCKET="$root/hook/control.sock" \
  CODEX_DOT_ALLOW_SEND=0 \
  "$root/bin/codex-dot-hook-h3a2" --no-daemon --enable tui_dots
```

示例保持只读。需要发送时，单次启动改用 `CODEX_DOT_ALLOW_SEND=1`。取消该变量并重启即可恢复只读，也可以使用 `runtime/bin/codex-dot-hook-h3a1`。仅回退控制能力时去掉控制变量再重启，或使用 `runtime/bin/codex-dot-hook-h2`。H1 接收端仍使用 `runtime/bin/codex-dot-hook`。完全回退时退出实验 TUI，去掉三个 Hook 变量，按原方式使用 `runtime/bin/codex-dot` 或系统 CLI。保留基线 `codex-dev`。旧 `dot-native` 已停止，历史实现可查 `acbdfd0`。

## 控制 v1

请求与响应均为 UTF-8 JSONL。每个请求使用非空字符串 `id`，按连接内读取顺序逐条应答。下例按请求、响应交替排列。第三次请求前用户已通过 TUI 打开房间。

```jsonl
{"id":"1","method":"initialize","version":1}
{"id":"1","result":{"version":1,"capabilities":["room.current"]}}
{"id":"2","method":"room.current"}
{"id":"2","result":{"room":null}}
{"id":"3","method":"room.current"}
{"id":"3","result":{"room":{"dot_id":"dot","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8"}}}
```

- 仅在 `open` / `resume` 时从已展示的房间取三个标识。启用发送后另持有事件发送器，控制任务没有官方客户端、登录凭据或历史消息。查询无远端请求。事件与查询分别传递，跨通道无到达顺序保证。
- 停放、关闭当前房间、撤权或禁用后查询为空。旧房间迟到的关闭不影响新前台。短暂远端断线保留视图。官方重置登录会结束控制连接，后续账号需重新启动实验端。
- 坏 JSON 和空白、缺失或非字符串 ID 分别返回 `invalid_json` 和 `invalid_id`，响应 ID 为空值。握手前查询返回 `not_initialized`。重复握手允许，错误版本返回 `unsupported_version` 且保留先前成功的握手。未启用的方法返回 `unknown_method`，包括只读模式下的发送。开房、切换和引用尚未开放。
- 请求上限为含换行的 4096 字节。超限、EOF 或单次写响应超过 5 秒时结束控制连接，丢弃未完成的请求行。控制端中断不触发重连或关闭事件流。

### 可选纯文字发送

握手能力列表包含 `message.send` 后才能发送。把 `room.current` 取得的 `room_id` 和 `generation` 原样带回。以下是一次合成请求及两条响应。

```jsonl
{"id":"call-1","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","text":"第一行\n第二行"}
{"id":"call-1","result":{"status":"accepted","attempt_id":"0ecb53b9-dfc5-49b1-aad9-be29d66dfe11"}}
{"id":"call-1","result":{"status":"confirmed","attempt_id":"0ecb53b9-dfc5-49b1-aad9-be29d66dfe11","message_id":"m5"}}
```

- 只接受示例中的五个字段。正文须含非空白字符，保留换行、首尾空格和斜线命令字面量。使用普通文字消息，不走终端按键、输入框替换或命令解析。整行仍受 4096 字节限制。
- 每个控制连接串行处理。应用事件实际执行时，重新检查房间、代次、展示状态、开关及草稿。拒绝时返回 `failed` 和 `reason`，包括 `invalid_params`、`stale_room`、`draft_conflict`、`busy` 或 `not_queued`。不改用户已有的输入、引用或重试草稿。
- `accepted` 表示已进入官方队列，纯文字的尝试 ID 等于官方请求 ID。仅当该尝试退出待发队列，且官方已合并的本人消息含对应请求 ID 时返回 `confirmed`。HTTP 回包和实时本人回显谁先到都可以。控制结果逐行写出，不走 H2 快照合并。Dot 回信单独走事件通道，可能晚到、多条或无引用。
- 等待接纳超过 5 秒、接纳后等待确认超过 60 秒、视图失活导致确认中断或官方未能核实投递时返回 `unknown`。接纳前失去结果时可能没有尝试 ID。断开后也可能已提交。不要自动补发，先在 TUI 核对。官方失败草稿恢复仍然生效。
- 同一连接记住已接纳或结果未知的调用 ID，再次发送会返回 `duplicate_id`，不会重放结果。没有跨连接持久去重。每次发送使用新 ID，等终态后再发下一条。停放、换房不会撤销已进入官方队列的发送。

## 输出 v2

v2 增加视图失活帧，接收端需识别两种事件。仅支持 v1 时使用 H1 构建和 `0724bb9` 的对照脚本。未设置变量时两版均不连接接收端。

客户端单向写入 UTF-8 JSONL，每行一个事件。没有握手、RPC 输入、落盘队列或额外的网络监听。示例为合成数据。

```json
{"version":2,"sequence":1,"event":"dot.snapshot","origin":{"source":"open"},"dot_id":"dot","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","activity":null,"typing":null,"viewer_read_at":null,"dot_read_at":null,"messages":[{"id":"m1","author":"dot","created_at":"2026-01-01T09:00:00Z","updated_at":null,"text":"hello","reply_to":null,"reply_root":null,"files":[]}]}
```

- `generation` 来自官方房间实例。首帧包含已载入历史，按房间和消息 ID 对照。每帧覆盖当前观察结果。不要按行追加到聊天历史，或用缺行判断删除。
- `author` 为 `self` 或 `dot`。正文可为空，换行按 JSON 转义。回复关系只含消息 ID。文件仅提供可空的 `id`、`name` 和 `mime_type`，无下载链接或图像字节。此版本不投影任务卡片、反应或附件进度。
- `typing` 为空或含 `text`、`emoji` 的对象。`activity` 为官方标签或空值。已读时间来自官方当前状态。没有额外推断。
- 在 TUI 任务上选取消息的共享引用，跳过相同的内部视图。后台任务序列化和写 socket。Tokio watch 合并尚未发送的更新，慢读时中间状态可能缺失。内部消息变化也可能产生相同的 JSON。切换房间不会撤回已排队的旧帧。没有可靠交付保证。
- 每帧可能含完整的已加载正文。仅交给当次交互的接收方。长历史成本见下方 H2 记录。

### 来源和生命周期

`sequence` 从 1 开始，按连接内产生的帧递增。不是远端游标。接收端必须把连接身份、房间、代次和自身绑定一起核对。首帧、换代、序号跳跃、恢复前台均重新建立基线。跳号表示中间快照或生命周期通知已合并，不能据此判断具体丢失了什么。没有跳号也不能排除上游漏推。

| 事件 | `origin.source` | 含义 |
| --- | --- | --- |
| `dot.snapshot` | `open` / `resume` | 官方完成首屏 / 重新展示缓存。两者均含旧历史 |
| `dot.snapshot` | `history` / `reconcile` | 向前翻页 / HTTP 重新核对。补齐、编辑、删除都可能改变可见集合 |
| `dot.snapshot` | `push` | `origin.push_ids` 只包含普通实时批次中提供完整正文、原房间缓存未见且处理后可见的 Dot 消息 ID。这里的正文指官方解析得到完整消息对象，可只含图片 |
| `dot.snapshot` | `subscribed` / `disconnected` | 官方订阅结果带 `origin.gap`，同批补发不列为普通推送。远端掉线不代表用户关闭房间 |
| `dot.snapshot` | `send` / `state` | 官方成功发送事件触发的视图变化 / 其他状态变化，包括本人回显。同一内容未变化可无帧，不能用作发送回执协议 |
| `dot.inactive` | `parked` / `closed` | 当前代次停放或关闭。撤权使用官方关闭路径。没有正文、房间 ID 或消息列表 |
| `dot.inactive` | `disabled` / `login_changed` | 功能停用 / 官方清除身份。清除身份后当前 Hook 停止，恢复输出需启动新进程 |

```json
{"version":2,"sequence":2,"generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","event":"dot.inactive","origin":{"source":"parked"}}
```

只观察最近展示的代次。旧房间后台更新不投递到新房间。已在写入的旧帧无法撤回。单帧 socket 写入超过 5 秒会结束旁路，接收方忽略最后的半行。EOF 只说明本地流结束。连接退出、异常中止均没有最终通知保证。

`push_ids` 说明本帧的传输来源。未载入的旧消息仍可能被重放，传输来源也不能证明归属某次调用。不要把状态帧做差后直接导入 Pi。遇到不连续、归属不明或历史重放时只更新展示。H2 不维护长期去重库，不修改官方同步逻辑。

## macOS 离线复现

从 Codex 仓库根目录在独立 shell 执行。WorkSSD 已准备 Rust 1.99.1、just、nextest、Python 3.12 venv、pexpect、pyte 和原版二进制。下列脚本用合成账号和临时目录，测试结束清理这次的临时根目录。PTY 仅用于测试输入和核对屏幕，Hook 输出由 socket 直接读取。

```sh
(
  set -eo pipefail
  source ../runtime/env.sh
  scratch=$(mktemp -d /Volumes/WorkSSD/projects/codex/.tXXXXXXXX)
  trap 'python3 -IB -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$scratch"' EXIT
  export HOME="$scratch/user" CODEX_HOME="$scratch/home" XDG_CACHE_HOME="$scratch/cache" TMPDIR="$scratch/"
  export TERM=xterm-256color COLORTERM=truecolor
  unset NO_COLOR CODEX_DOT_HOOK_SOCKET CODEX_DOT_CONTROL_SOCKET CODEX_DOT_ALLOW_SEND
  mkdir -p "$HOME" "$CODEX_HOME" "$XDG_CACHE_HOME"
  python3 -IB .github/scripts/verify_cargo_workspace_manifests.py
  cd codex-rs
  cargo rustc --locked -p codex-cli --bin codex -- -Cdebuginfo=0
  just test -p codex-tui --locked --retries 0 -E 'test(app::dots::) | test(dot::)'
  just test -p codex-tui --locked --retries 0
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex"
)
```

[五组对照脚本](../scripts/dot_hook_compare.py)只允许被测 CLI 访问回环服务及指定的本地 socket。依次运行原版、实验版全关、仅事件、仅控制和双开。订阅确认在首屏后发出，避免和官方首次重试同时触发。对比版本、App Server 初始化、子进程、Dot 请求计数及分页参数。确认提交 /dot 前事件通道尚未连接，控制通道可握手且房间为空，终端在首屏、补齐、重连和恢复后各标记按序且仅出现一次。单房间场景逐帧核对代次和可用的房间身份，停放后只允许恢复或关闭。插件轮询和账号刷新按定时任务运行，不纳入次数比较。五组只读对照 `MATCH` 后，再用双通道和仅控制分别开启发送，各自验证两次 POST。全套测试还可能在仓库内生成 nextest 报告和临时编辑器文件，核对后清理本次产物。

## H1 离线验收记录

- 构建成功，安装副本与 debug 目标逐字节相同，arm64 UUID 为 `C8FB243C-BB2F-3395-91D6-44AD55D68651`。开发版链接器提示异常展开表超过 16 MiB。Rust 格式、工作区清单和对照脚本 Ruff 检查通过。
- Dot 专项 85/85，含 84 项既有回归和一项 Hook 测试。完整 TUI 套件 7251 通过、10 跳过。
- 三组对照 `MATCH`。每组主 Dot、目录各一次，房间信息 5 次、消息读取 7 次，含一次 `after=m1`。WebSocket 两次（初连及一次故意断线后的重连），输入心跳一次，发送消息零次。三次进程抽查均无额外子进程。
- 仅开启组取得快照。m1 首屏后只推 m3，官方历史补回 m2。断线重连后仅 HTTP 提供 m4。快照最终按 m1、m2、m3、m4 排列。接收端关闭后仍可进入 `/agents`。未使用真实凭据、真实房间、Pi 或 Orca。

## H1 真实主房间验证 · 2026-12-21

使用上面记录的 arm64 构建、WorkSSD 已登录的 `runtime/home`、`runtime/cache` 和 `--no-daemon`。本次复用此前原版验证的个人实验 Home，与系统 Codex 目录分开。两次启动依次执行。未验证 H1 与原版基线各自独立的凭据、数据库、日志、缓存或并行刷新。临时 PTY 驱动官方界面，接收端在私有临时目录监听，只在内存中比较快照。真实主房间保留 3 条本人提交和 4 条 Dot 回信。未改登录、系统 CLI 或 Orca 设置。

以按回车为零点，单位为秒。每种交互一个样本。本人回显取首次出现已确认本人消息的快照，读位置取 `dot_read_at` 首次变化。活动和输入列分别记录 `working` 和非空 `typing`。各时间均为本机接收时刻。

| 交互 | 本人回显 | 活动 | 对端读位置变化 | 输入状态 | 文字回复 | 图片附件 | 回到 idle |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 短文本核对 | 1.426 | 1.799 | 1.846 | 2.934 | 7.120 | — | 9.733 |
| 文字附 PNG | 4.202 | 4.669 | 4.736 | 5.889 | 11.512 | 32.692 | 35.006 |
| 引用第一轮回复 | 1.515 | 1.659 | 1.717 | 2.900 | 11.188 | — | 13.262 |

### 操作和观察

1. 终端输入 `/dot`。首次 2.651 秒收到首帧，20 条消息、7 个文件引用，房间身份、代次、作者和双方读位置可读。接收端检查了每帧的版本、事件名、消息 ID 唯一性和无本地占位。
2. 用一次性标记核对短文本。本人回显完整，Dot 按要求原样返回指定标记。通过 TUI 粘贴一张左红右蓝的合成 PNG 并附文字，回显正文与提交相符，文件带 ID、名称和 MIME。Dot 先回复正确色序，21.180 秒后另发无正文的 PNG。两条回信有不同的消息 ID。首个文本结果到达时活动仍为 working。
3. 进入 `/agents` 并返回。重新启动再打开 `/dot` 用时 2.498 秒，前两轮的 5 条测试消息在首帧末尾。支持 Kitty 图形协议的测试终端在消息导航中解析到官方 TUI 渲染的左红右蓝和左蓝右红预览。像素验证独立于 Hook。没有测原图一致性或从提交到像素就绪的耗时。
4. 用 Ctrl+X 后接 `[` 进入消息导航，选择带标记的第一轮回复，按 `r` 核对引用后提交短文本。本人和 Dot 回复均含 `reply_to`、`reply_root`，引用目标能在本次带标记的消息中找到，Dot 回复与指定标记一致。未检查每个根 ID 的完整祖先链。
5. 进入导航时载入 20 条较早消息，窗口从 20 增至 40。关闭房间再 `/dot`，2.508 秒后同房间出现新代次，20 条消息的 ID 均已见过。Ctrl+/ 切到编程界面再返回，在这次内容未变的切换中没有新增快照。没有独立的关闭或停放通知。

### 对下阶段的约束

新增 ID 可能来自向前翻页，首个文本回复也可能早于图片。H2 需要从官方业务路径区分事件来源和视图生命周期。单靠 ID 差集、静默超时或 `idle` 无法确定消息归属和一轮结束。Hook 仍只输出元数据和文字，发送全部由 TUI 完成。没有验证外部控制、主动来信归属、真实断网恢复、并发多端或 Pi 接入。两次测试进程均已结束，临时脚本、socket 和测试图片已清理。

## H2 本机验收 · 2026-12-21

以 `0724bb9` 为基线。首次 H2 验收构建的 Mach-O UUID 为 `7FC7BAC6-D14D-3629-A7E9-1D1A868458C6`。开发版链接器仍提示异常展开表较大。H1 二进制保留。只用临时 Home、合成登录和本地模拟服务。H1 实机数据不计入 H2。

- 完整 TUI 套件 7256 通过、10 跳过。Dot 专项 90/90，包含 84 项既有测试和 6 项 Hook 测试。Rust 格式、工作区清单、Ruff 及文档示例解析均通过。
- [三组对照](../scripts/dot_hook_compare.py)得到 `MATCH`。原版、关闭、开启三组的主 Dot、目录各 1 次，房间信息 6 次、消息 8 次，含一次 `after=m1`。两次 WebSocket 建连包含一次故意断开后的重连，输入心跳 1 次、消息提交 0 次。相较 H1 新增停放与恢复操作。
- 开启组首屏 `open` 序号为 1。普通推送仅标记 m3，随后 `reconcile` 补齐 m2。远端断开与重新订阅分别观测到 `disconnected` 和带缺口的 `subscribed`，再次核对补齐 m4。Ctrl+/ 停放、恢复使用相同代次，关闭时取到无正文的 `closed`。另一次临时对照在首帧后关闭接收端，TUI 仍完成补齐、断线重连、切换和目录操作，未重新连接接收端。
- [Hook 专项](../codex-rs/tui/src/app/dots/hook_tests.rs)使用官方测试房间及处理函数，覆盖不可见和占位过滤、翻页、同 ID 重放、同文异 ID、本人回显、握手补发、编辑和删除。换房测试构造两个房间，旧房间迟到消息只更新原缓存，关闭旧房间不撤销当前视图。另行验证撤权、停用、登录失效、静默和断开接收端。换房与身份变更由本地夹具触发。
- 慢读测试中，首帧序号 1，加载 2,000 条后为 2，再连续追加 32 次，最新观察值为 34，包含 2,032 条消息。读取滞后的观察者从 2 直接看到 34，跳过 31 个中间状态。另一个测试先填满本机 socket 缓冲区，用 Tokio 暂停时钟验证即使没有后续事件，写入也会超时。合并范围取决于读取时机，没有固定丢帧比例。
- 本机首次 H2 验收构建一次采样，2,000 条短消息的快照含换行共 329,138 字节，前台构建视图约 0.82 毫秒，后台同等 JSON 投影与编码约 22.05 毫秒。可用 `just test -p codex-tui --locked --no-capture -E 'test(silent_reader_coalesces)'` 查看本次运行输出。测量不含网络与 socket 写入。性能随正文长度、已加载历史和机器负载变化。
- H2 仅输出观察结果。没有连接真实房间、投递 Pi、验证多端并发或开启外部控制。

### H2 复核后复测

接收端退出后仅在旧帧仍存在时清空。补充开房时点、屏幕顺序和唯一性、逐帧代次、停放期间额外推送断言。临时注入错序、重复、跨代和停放期推送四个反例，均被拒绝。新构建 `runtime/bin/codex-dot-hook-h2` 的 UUID 为 `B7BAA5C2-EF18-338E-9FA7-EC2866C157BB`，与构建目标逐字节相同。Dot 专项 90/90、三组 PTY 对照 MATCH。完整套件和性能采样沿用前一次验收记录。

## H3a-1 本机验收 · 2026-12-21

基于 H2 `8183f76`。实验构建 `runtime/bin/codex-dot-hook-h3a1` 与 debug 目标逐字节相同，arm64 UUID 为 `C070F0E5-A22B-30FE-9727-18C0DE6CB0E9`。开发版链接器仍提示异常展开表较大。保留 H2 二进制。

- Dot 专项 93/93，完整 TUI 7259 通过、10 跳过。Rust 格式、工作区清单、脚本 Ruff 检查通过。仅使用临时 Home、合成登录和回环服务。
- 五组 PTY 对照 `MATCH`。每组主 Dot 和目录各 1 次、房间信息 6 次、消息读取 8 次（含 1 次 `after=m1`）、WebSocket 连接 2 次、输入心跳 1 次、消息提交 0 次。App Server、房间及目录抽查均无额外子进程。未配置控制变量时单独启用事件通道，H2 正常工作。
- 控制单开与双开均验证开房前为空、首屏后只返回三个标识、停放为空、恢复后代次不变、关闭为空。双开时控制查询与事件首帧代次一致。拒绝 `send`、`dot.open` 和 `room.switch`，当前房间不变。
- Rust 测试覆盖分段输入、坏帧、握手前查询、版本不符与重握手、超长行及写超时。使用官方测试房间核对换房、旧房迟到与关闭、撤权、禁用清空及登录重置断开。
- 另两次临时 PTY 实验在首屏查询后关闭控制端，或把两个变量设为同一事件路径。两次均继续收到 H2 推送、补齐、重连、停放、恢复和关闭。两项不在默认五组脚本中。
- 未使用真实账号或房间，未接入 Pi 或 Orca。此版仅支持握手与查询，文字发送留给 H3a-2。

## H3a-2 本机验收 · 2026-12-21

基于 H3a-1 `ad997ec`。实验二进制 `runtime/bin/codex-dot-hook-h3a2` 与 debug 目标逐字节相同，arm64 UUID 为 `FEFD9FE7-C38B-3F81-BE2B-9A4D9E20D11D`。H3a-1 二进制保留。开发版链接器仍提示异常展开表较大。

- Dot 专项 95/95，完整 TUI 7261 通过、10 跳过。Rust 格式、Cargo 工作区清单、Ruff 检查通过。与 H3a-1 相比，官方文件变更限于 `dot/mod.rs`（增加 13 行）和 `app/dots/mod.rs`（增加 11 行、删除 3 行）。未改官方发送函数。
- 新增 Rust 用例让控制请求入队后再停放，验证实际派发时拒绝且待发和重试队列为空。另测未握手、旧代次、空白、额外引用字段以及丢失确认后的重复调用。事件调试输出只含名称。
- 另一次临时 PTY 测试让 POST 返回错误请求 ID，官方回读也未找到对应消息。控制端收到 `unknown`，同一 ID 再次请求得到 `duplicate_id`，只观察到一次 POST，官方输入框恢复了草稿。
- 五组只读 PTY 对照 `MATCH`。每组主 Dot 与目录各 1 次、房间信息 6 次、消息读取 8 次、WebSocket 连接 2 次、输入心跳 1 次、消息提交 0 次。两组只读控制端均拒绝 `message.send`。
- 另外两组分别开启双通道与仅控制。停放时返回 `stale_room`，手动草稿存在时返回 `draft_conflict` 且原文仍在输入框。清除草稿后两次发送相同的多行文字，各组各有 2 次 POST、2 个不同的官方尝试 ID。逐项验证正文、空附件、请求 ID 和幂等标识。第一条 HTTP 确认 m5，第二条模拟服务等到控制端收到本人实时推送对应的 m6 确认后才放行 HTTP 响应。两组均在终端看到 m7 回信。双开组事件中 m5、m6 只出现为本人，只有 m7 被标记为 Dot 新增。
- 另做临时手动发送对照。原版与同时启用事件、控制、发送的实验版都用终端输入一次 `MANUAL-TEST`，每组 1 次 POST，Dot 请求计数及分页参数一致。控制端查询仍正常，事件端将其标为本人。该对照和错误回执实验不包含在七组脚本中。
- 初次试跑曾在等待确认时超时，另一次未出现首屏。脚本改为等界面标记、等确认期间持续读取 PTY，随后完整七组跑通。额外手动对照也遇到过首屏和补齐时序问题，最终仅将启动等待从 3 秒改为 5 秒，保留开房后的 3 秒窗口。脚本仍依赖终端及官方定时任务的调度，不把一次本机结果作为时延承诺。
- 仅使用临时 Home、合成身份与回环模拟服务。未使用真实 Dot、Pi 或 Orca，未验证跨进程重复调用、引用及图片发送。
