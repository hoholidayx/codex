# Dot TUI Hook · 有序图片与临时文件交接

2026-12-23，个人分支 `codex-dot`，上游对照 `f3db171`。仅 Unix 交互式 TUI。用户仍在终端使用 `/dot`、`/agents`。不启动独立的 Dot 协议进程，也不改变 App Server 方法。

日常启停、故障排查和回退见 [Codex Dot 本机运维](dot-operations.md)。

## 挂点和边界

[App::handle_dot](../codex-rs/tui/src/app/dots/mod.rs) 消费事件前保留来源，处理完毕后调用 [State::observe](../codex-rs/tui/src/app/dots/hook.rs)。仅当 widget 匹配当前房间，且历史已进入 `Presented` 时发布完整快照。取官方 `Room::is_visible` 的结果。提前返回或处理失败不发布快照。没有第二条订阅、恢复、分页或发送路径。

同文件的 `park_dot` 与 [account.rs](../codex-rs/tui/src/app/dots/account.rs) 的关闭、功能停用和登录状态重置通知 Hook，覆盖不经过上述事件尾部的切换。官方 TUI 决定已读、心跳、后台处理和预览。H2 通道只输出。H3a-1 在既有 Hook 内增加[只读控制通道](../codex-rs/tui/src/app/dots/hook_control.rs)，复用前台展示及失活通知，未增加官方挂点。

[控制通道](../codex-rs/tui/src/app/dots/hook_control.rs) 将本轮原文、有序本地图片和可选引用转换成 Unix 专用的 [HookSend](../codex-rs/tui/src/dot/mod.rs)。TUI 在派发时核对前台和手动草稿。外部引用按官方 `Room::reply_parent` 查找主列表或已载入回复线程中的目标，再用 `Room::can_send_reply` 判断是否可引用，避免无效目标进入重试草稿。TUI 从输入框生成图注，Hook 直接使用传入的原文。两者通过 [App::enqueue_dot_message](../codex-rs/tui/src/app/dots/sending.rs) 同步入队，Hook 只取本次追加的队列项 ID。登录、发送、确认和恢复均由官方代码处理。

## 启用

### N4g 托管启动

默认仍在终端用 `/dot` 或 `/agents`。仅给受管进程设置 `CODEX_DOT_OPEN_PRIMARY=1`。TUI 首次启动建立本地会话后，[启动回调](../codex-rs/tui/src/app/session_lifecycle.rs) 派发与 `/dot` 相同的 `Event::Open(None, OpenOrigin::Conversation)`。官方 `tui_dots` 开关、登录、选房、同步及已读行为仍生效。开房不提交聊天消息。该变量独立于 socket 设置，不要全局导出。

pi-dots 的 Server 使用 `--no-daemon --enable tui_dots` 和独立 PTY。按下方步骤编译后，在 `codex-rs` 下执行 `install -m 755 "$CARGO_TARGET_DIR/debug/codex" "$CODEX_DOT_RUNTIME/bin/codex-dot-managed"`。手动模式和官方程序无需替换。

2026-12-23 回环验收使用 arm64 构建 `B12BA184-445B-3657-922B-BFB1DAF4BD62`。`--primary` 未输入 `/dot` 即打开主房间，验证控制、事件、停放、恢复和重连，消息提交为零。与 pi-dots `1c83f82` 另测托管 Chat、原生图片发送、SSE 来图、下载及切回手动模式。测试使用合成账号，未切换在用服务。

### 手动配置通道

由本机接收方先在用户私有目录创建 Unix stream 监听 socket。给该次 TUI 进程按需设置两个 socket 的绝对路径。未设置或使用相对路径会关闭对应通道。两个 socket 填相同路径时只使用事件通道。接收端负责清理 socket 文件。

| 变量 | 首次连接时机 | 用途 |
| --- | --- | --- |
| `CODEX_DOT_HOOK_SOCKET` | 首次展示前台房间 | H2 事件 v2，只写 |
| `CODEX_DOT_IMAGE_DIR` | 随控制通道启用，默认关闭 | 用已有目录保存选定的房间图片 |
| `CODEX_DOT_CONTROL_SOCKET` | TUI 构造 Dot 状态时，允许在开房前握手 | 控制 v2，默认只读 |
| `CODEX_DOT_ALLOW_SEND=1` | 与控制通道同时生效 | 允许当前控制端向已展示的前台房间发送文字、引用回复或一组图片 |

每条连接只尝试一次，失败或断开后 TUI 继续运行，需重新启动实验 TUI 才能重新连接。WorkSSD 上的 `runtime/bin/codex-dot-hook-h3c2` 可用于下方只读示例。临时文件交接请改用支持 `message.send.paste` 的新版构建。使用时明确指定实验 Home 和缓存，否则遵循 Codex 自身的默认目录规则。下面是已有独立登录和接收端时的手动启动示例。真实房间会触发官方联网行为。

```sh
root=/Volumes/WorkSSD/projects/codex/runtime
CODEX_HOME="$root/hook/home" XDG_CACHE_HOME="$root/hook/cache" \
  CODEX_DOT_HOOK_SOCKET="$root/hook/events.sock" \
  CODEX_DOT_CONTROL_SOCKET="$root/hook/control.sock" \
  CODEX_DOT_ALLOW_SEND=0 \
  "$root/bin/codex-dot-hook-h3c2" --no-daemon --enable tui_dots
```

去掉发送变量并重启可恢复只读，去掉控制变量可仅保留 H2。按需下载需额外设置下文的图片目录。完全回退时退出实验版，使用原有 `codex-dot` 或系统 CLI。旧版控制端需搭配其 v1 构建。

## 控制 v2

控制协议 v2 使用 UTF-8 JSONL。每条请求只回一行。握手拒绝 v1，旧客户端不会误等第二条发送响应。事件协议仍为 H2 v2。两条连接之间没有顺序保证。

```jsonl
{"id":"1","method":"initialize","version":2}
{"id":"1","result":{"version":2,"capabilities":["room.current","message.send","message.send.reply_to","message.send.image","message.send.paste"]}}
{"id":"2","method":"room.current"}
{"id":"2","result":{"room":{"dot_id":"dot","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8"}}}
{"id":"3","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","text":"第一行\n第二行"}
{"id":"3","result":{"request_id":"0ecb53b9-dfc5-49b1-aad9-be29d66dfe11"}}
{"id":"4","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","text":"回复这一条","reply_to":"m7"}
{"id":"4","result":{"request_id":"2aa69de5-a14e-443d-9fdd-65b0e35a2c1a"}}
```

- 默认只有 `room.current`。未开房、停放和关闭时返回 `room: null`。发送需单次设置 `CODEX_DOT_ALLOW_SEND=1`。原样带回前台房间和代次，引用可选，只传直接父消息 ID。请求、响应和事件均按换行分隔，Hook 不设固定行长上限。控制端读到完整一行后派发，断开时丢弃未结束的半行。单次写入阻塞超过 5 秒结束对应连接。
- `id` 仅匹配请求与响应。重复使用会派发新命令。发送成功响应的 `request_id` 表示官方入队标识。失败后重发同文并引用同一目标时，官方可能沿用原 ID。调用方按本地调用区分轮次，不能假定每次都有新 ID。调用方在同一房间和代次的 H2 快照中按 `author=self` 和 `request_id` 匹配本人回显，取消息 `id`。Dot 的 `reply_to` 可以指向该消息。非本人消息的 `request_id` 为 null。
- `message.send` 忽略 `metadata` 等无关字段。不支持的 `attachments`、`files` 以及格式错误的 `images` 或 `reply_to` 仍返回 `invalid_params`，防止丢掉附件或引用后直接发送正文。
- 对于发送，控制通道单独使用时只知道入队结果。Hook 不等待投递、不去重、不补发。断连、没有看到回显或结果不明时由调用方核对。投递失败和重试草稿沿用官方 TUI 行为。
- 错误示例为 `{"id":"4","error":"stale_room"}`。换房、手动草稿冲突、无效目标或参数分别返回 `stale_room`、`draft_conflict`、`reply_unavailable`、`invalid_params`。未入队返回 `not_queued`，派发失联返回 `unavailable`。握手版本不符返回 `unsupported_version`，只读时发送返回 `unknown_method`。

## H3c 图片发送

握手中的 `message.send.image` 是 `message.send` 的能力标记。沿用控制 v2 和 `CODEX_DOT_ALLOW_SEND=1`，开启发送就允许控制端指定 TUI 可读的本地图片。`CODEX_DOT_IMAGE_DIR` 只用于下载。若要保留文字发送并关闭发图，可回退到 `runtime/bin/codex-dot-hook-h3b`。

```jsonl
{"id":"5","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","images":["/tmp/dot images/sample 1.png"]}
{"id":"5","result":{"request_id":"c0de69cc-611f-4c3b-97c1-f5c9d9826aa6"}}
{"id":"6","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","images":["/tmp/dot images/sample 2.jpeg"],"text":"请读出图中数字和左右颜色。"}
{"id":"6","result":{"request_id":"dc487bc5-1516-47e6-a4b9-475537cf4882"}}
{"id":"7","method":"message.send","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","images":["/tmp/blue.jpeg","/tmp/red.png"],"text":"按顺序说出颜色。"}
{"id":"7","result":{"request_id":"7d11f37a-eae6-44fe-93cd-7beaee58d487"}}
```

- `images` 出现时传 1 至 10 个非空本地路径，沿用官方 `MAX_IMAGES`。建议用绝对路径。路径交给官方上传流程，不解析 URL。纯图可省略 `text` 或传空串，图文保留首尾空白、换行和字面量 `[Image #1]`。仅文字仍需非空白正文。
- 返回官方队列中的 `retry.request`，图片任务的 `attempt` 只在本地标记上传尝试。入队时可能还没有读文件。等到 H2 本人回显带上文件 ID 再清理本地图片，失败后若要用官方草稿重试，保留原文件。重试期间更换文件可能改变请求 ID，H2 透传最终本人回显中的实际 ID。
- H3c-2 将路径按原顺序放入一条草稿。官方逐张上传，全部成功后提交一条消息。任一项格式错误时整条返回 `invalid_params`。入队后的上传失败仍由 TUI 处理，已上传的文件可能留在服务端。
- H3c-1 与 H3c-2 共用 `message.send.image` 标记。回退到 `runtime/bin/codex-dot-hook-h3c1` 仅支持单图，多图返回 `invalid_params`。旧版 H3c-1 仍有 4096 字节的控制请求行上限。

### 临时文件交给官方 PastedImages

本次在 `69132d1` 上增加可选方法 `message.send.paste`。仍用控制 v2、原发送开关和同一队列。旧 TUI 会返回 `unknown_method`，调用方不能把临时路径自动改用 `message.send` 重发。本轮使用下方离线构建的 `runtime/target/debug/codex`（arm64 UUID `BFD56217-A2C4-3A98-8E70-80FA1DAC7248`），原 `runtime/bin/codex-dot-hook-h3c2` 未替换。调试构建会随下一次编译变化。

```jsonl
{"id":"8","method":"message.send.paste","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","images":["/tmp/first.jpeg","/tmp/second.png"],"text":"请按顺序比较"}
```

- 长期有效的路径继续用 `message.send`。短期输入文件用 `message.send.paste`，在控制任务的阻塞线程中依次交给 [PastedImages::copy](../codex-rs/tui/src/clipboard_paste.rs)。副本保留原文件名供上传。复制失败返回 `image_unavailable`，整组不入队。请求成功返回 `request_id` 后可删除调用方的暂存文件。未收到控制响应时，HTTP 取消或超时本身无法确认交接。
- 两种入口都为可恢复草稿补齐官方图片占位和 `TextElement` 范围。首次发送仍使用原文。缺少范围时，[输入框提交](../codex-rs/tui/src/bottom_pane/chat_composer/attachment_state.rs)会丢弃对应图片。恢复草稿后按回车沿用官方图注、上传和重试规则。
- 副本归 TUI 会话所有。控制连接断开、上传结束、草稿放弃都不会立即清理，较早复制成功但后续步骤失败的文件也可能留到退出。[正常退出](../codex-rs/tui/src/app/startup.rs) 统一清理。强制终止可能残留。仅为临时来源使用该方法。
- 离线验证使用 `--upload`，先验普通路径不复制，再验证缺失源文件和双图交接。收到回执后删除两张源图、关闭控制通道，模拟第二张上传失败。手动重试只重传第二张，原请求 ID 和图片顺序保持，最终只提交一条，正常退出后临时副本为零。另用原生粘贴对照和普通路径重试复测。脚本使用解析后的临时 Home，避免 macOS 将 `/tmp` 与 `/private/tmp` 判为不同目录。自检时重新运行 `--upload`、`--images` 和 97 项 Dot 测试均通过。
- 2026-12-22，pi-dots 编辑接口通过上面的实验构建向真实主房间提交三条消息。退出后只读重开房间，四份合成输入均可按本人回显的附件 ID 下载，尺寸、左右色块与双图顺序正确。首次要求精确保色，Dot 直接引用并仅回复文字，表示无法读取原文件。另两次允许按预览重绘，双图与单图均收到直接引用和一张新 PNG。验证了发送端交接和回图归属，接收端精确读图仍未证实。正常退出后测试临时目录内没有粘贴副本。

## H3b 按需下载房间图片

原 H3b-1 和 H3b-2 合并成控制 v2 方法 `image.download`。为实验 TUI 设置 `CODEX_DOT_CONTROL_SOCKET` 和 `CODEX_DOT_IMAGE_DIR`。目录由调用方事先创建，相对路径以启动目录为基准。无需启用发送或终端图形。取消目录变量并重启即可关闭，握手不再列出该方法，调用返回 `unknown_method`。

```jsonl
{"id":"1","method":"initialize","version":2}
{"id":"1","result":{"version":2,"capabilities":["room.current","image.download"]}}
{"id":"2","method":"image.download","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","file_id":"red"}
{"id":"2","result":{"file_id":"red","path":"/tmp/dot images/.tmpABC123.png"}}
```

1. 在 H2 快照的 `messages[].files[].id` 中选取附件。保留消息 ID 和附件顺序，发送当前房间、代次和一个文件 ID。已知文件 ID 时只需控制通道。Hook 不遍历历史，不按作者或屏幕位置筛选。文件可用性由官方房间接口决定。
2. [控制端](../codex-rs/tui/src/app/dots/hook_control.rs) 调用前台房间现有的 [Client](../codex-rs/tui/src/dot/upload.rs)。`download_image` 和官方 `download_preview` 共用 `image_data`，沿用官方登录核对、元数据、图像类型、地址处理、20 MiB 上限与 GET 重试。只有 TUI 预览走缩放。Hook 直接保存下载字节，格式识别仅用于选择后缀。每次调用单独下载，图形终端可能另取一次预览。成功表示已写出服务端返回的内容。接收方遇到空文件或解码失败时保留附件占位。
3. `result.path` 是临时绝对路径。Markdown 可用 `![Dot 图片](</tmp/dot images/.tmpABC123.png>)`。按请求 ID 和文件 ID 更新原附件，不新增消息。控制请求串行，取图期间同一连接的后续命令会等待。H2 输出和终端交互独立。
4. 前台房间停放、切换、关闭或控制任务结束时释放文件。切换视图或读到控制端 EOF 会取消正在等待的下载。使用临时文件期间保持控制连接可读写。若已缓冲下一条命令，读取 EOF 会延后。需要持久展示时由接收方在路径有效时接纳文件。强制退出可能留下文件，启动方可清理本次专用目录。

参数缺失返回 `invalid_params`，房间或代次失效返回 `stale_room`，非图片或官方未能取回图片返回 `image_unavailable`，写入失败返回 `write_failed`。失败保留原快照和附件信息。回退构建为 `runtime/bin/codex-dot-hook-h3a3-v2`。

## 输出 v2

v2 增加视图失活帧，接收端需识别两种事件。仅支持 v1 时使用 H1 构建和 `0724bb9` 的对照脚本。未设置变量时两版均不连接接收端。

客户端单向写入 UTF-8 JSONL，每行一个事件。没有握手、RPC 输入、落盘队列或额外的网络监听。示例为合成数据。

```json
{"version":2,"sequence":1,"event":"dot.snapshot","origin":{"source":"open"},"dot_id":"dot","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","activity":null,"typing":null,"viewer_read_at":null,"dot_read_at":null,"messages":[{"id":"m1","request_id":null,"author":"dot","created_at":"2026-01-01T09:00:00Z","updated_at":null,"text":"hello","reply_to":null,"reply_root":null,"files":[]}]}
```

- `generation` 来自官方房间实例。首帧包含已载入历史，按房间和消息 ID 对照。每帧覆盖当前观察结果。不要按行追加到聊天历史，或用缺行判断删除。
- `author` 为 `self` 或 `dot`。正文可为空，换行按 JSON 转义。回复关系只含消息 ID。文件提供可空的 `id`、`name` 和 `mime_type`。下载结果通过控制通道返回，快照不含本地路径、下载链接或图像字节。此版本不投影任务卡片、反应或附件进度。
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

从 Codex 仓库根目录在独立 shell 执行。WorkSSD 已准备 Rust 1.99.1、just、nextest、Python 3.12 venv、pexpect、pyte、Pillow（图片对照）和原版二进制。下列脚本用合成账号和临时目录，测试结束清理这次的临时根目录。PTY 仅用于测试输入和核对屏幕，Hook 输出由 socket 直接读取。

```sh
(
  set -eo pipefail
  source ../runtime/env.sh
  scratch=$(mktemp -d /Volumes/WorkSSD/projects/codex/.tXXXXXXXX)
  trap 'python3 -IB -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$scratch"' EXIT
  export HOME="$scratch/user" CODEX_HOME="$scratch/home" XDG_CACHE_HOME="$scratch/cache" TMPDIR="$scratch/"
  export TERM=xterm-256color COLORTERM=truecolor
  unset NO_COLOR CODEX_DOT_IMAGE_DIR CODEX_DOT_HOOK_SOCKET CODEX_DOT_CONTROL_SOCKET CODEX_DOT_ALLOW_SEND
  mkdir -p "$HOME" "$CODEX_HOME" "$XDG_CACHE_HOME"
  python3 -IB .github/scripts/verify_cargo_workspace_manifests.py
  cd codex-rs
  cargo rustc --locked -p codex-cli --bin codex -- -Cdebuginfo=0
  just test -p codex-tui --locked --retries 0 -E 'test(app::dots::) | test(dot::)'
  just test -p codex-tui --locked --retries 0
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex"
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex" --primary
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex" --images
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex" --upload
)
```

[对照脚本](../scripts/dot_hook_compare.py)只允许被测 CLI 访问回环服务及指定的本地 socket。依次运行原版、实验版全关、仅事件、仅控制和双开。订阅确认在首屏后发出，避免和官方首次重试同时触发。对比版本、App Server 初始化、子进程、Dot 请求计数及分页参数。确认提交 /dot 前事件通道尚未连接，控制通道可握手且房间为空，终端在首屏、补齐、重连和恢复后各标记按序且仅出现一次。单房间场景逐帧核对代次和可用的房间身份，停放后只允许恢复或关闭。插件轮询和账号刷新按定时任务运行，不纳入次数比较。五组只读对照 `MATCH` 后，再用双通道和仅控制分别开启发送，各自验证四次 POST，包含普通文字两次、嵌套回复一次和模拟错误确认一次。另用 `--images` 在无图形预览的 PTY 下对照原版和实验版，验证按需下载、连续请求、停放和断开控制连接时的清理。`--upload` 单独跑实验版，回环服务核对单图和双图的上传、提交与本人回显，再拒绝第二张图片，核对没有残缺消息。图片专项使用各自的操作序列，重连和 `/agents` 由常规对照覆盖。全套测试还可能在仓库内生成 nextest 报告和临时编辑器文件，核对后清理本次产物。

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

## H3a-1 历史验收（控制 v1） · 2026-12-21

基于 H2 `8183f76`。实验构建 `runtime/bin/codex-dot-hook-h3a1` 与 debug 目标逐字节相同，arm64 UUID 为 `C070F0E5-A22B-30FE-9727-18C0DE6CB0E9`。开发版链接器仍提示异常展开表较大。保留 H2 二进制。

- Dot 专项 93/93，完整 TUI 7259 通过、10 跳过。Rust 格式、工作区清单、脚本 Ruff 检查通过。仅使用临时 Home、合成登录和回环服务。
- 五组 PTY 对照 `MATCH`。每组主 Dot 和目录各 1 次、房间信息 6 次、消息读取 8 次（含 1 次 `after=m1`）、WebSocket 连接 2 次、输入心跳 1 次、消息提交 0 次。App Server、房间及目录抽查均无额外子进程。未配置控制变量时单独启用事件通道，H2 正常工作。
- 控制单开与双开均验证开房前为空、首屏后只返回三个标识、停放为空、恢复后代次不变、关闭为空。双开时控制查询与事件首帧代次一致。拒绝 `send`、`dot.open` 和 `room.switch`，当前房间不变。
- Rust 测试覆盖分段输入、坏帧、握手前查询、版本不符与重握手、超长行及写超时。使用官方测试房间核对换房、旧房迟到与关闭、撤权、禁用清空及登录重置断开。
- 另两次临时 PTY 实验在首屏查询后关闭控制端，或把两个变量设为同一事件路径。两次均继续收到 H2 推送、补齐、重连、停放、恢复和关闭。两项不在默认五组脚本中。
- 未使用真实账号或房间，未接入 Pi 或 Orca。此版仅支持握手与查询，文字发送留给 H3a-2。

## H3a-2 历史验收（控制 v1） · 2026-12-21

基于 H3a-1 `ad997ec`。实验二进制 `runtime/bin/codex-dot-hook-h3a2` 与 debug 目标逐字节相同，arm64 UUID 为 `FEFD9FE7-C38B-3F81-BE2B-9A4D9E20D11D`。H3a-1 二进制保留。开发版链接器仍提示异常展开表较大。

- Dot 专项 95/95，完整 TUI 7261 通过、10 跳过。Rust 格式、Cargo 工作区清单、Ruff 检查通过。与 H3a-1 相比，官方文件变更限于 `dot/mod.rs`（增加 13 行）和 `app/dots/mod.rs`（增加 11 行、删除 3 行）。未改官方发送函数。
- 新增 Rust 用例让控制请求入队后再停放，验证实际派发时拒绝且待发和重试队列为空。另测未握手、旧代次、空白、额外引用字段以及丢失确认后的重复调用。事件调试输出只含名称。
- 另一次临时 PTY 测试让 POST 返回错误请求 ID，官方回读也未找到对应消息。控制端收到 `unknown`，同一 ID 再次请求得到 `duplicate_id`，只观察到一次 POST，官方输入框恢复了草稿。
- 五组只读 PTY 对照 `MATCH`。每组主 Dot 与目录各 1 次、房间信息 6 次、消息读取 8 次、WebSocket 连接 2 次、输入心跳 1 次、消息提交 0 次。两组只读控制端均拒绝 `message.send`。
- 另外两组分别开启双通道与仅控制。停放时返回 `stale_room`，手动草稿存在时返回 `draft_conflict` 且原文仍在输入框。清除草稿后两次发送相同的多行文字，各组各有 2 次 POST、2 个不同的官方尝试 ID。逐项验证正文、空附件、请求 ID 和幂等标识。第一条 HTTP 确认 m5，第二条模拟服务等到控制端收到本人实时推送对应的 m6 确认后才放行 HTTP 响应。两组均在终端看到 m7 回信。双开组事件中 m5、m6 只出现为本人，只有 m7 被标记为 Dot 新增。
- 另做临时手动发送对照。原版与同时启用事件、控制、发送的实验版都用终端输入一次 `MANUAL-TEST`，每组 1 次 POST，Dot 请求计数及分页参数一致。控制端查询仍正常，事件端将其标为本人。该对照和错误回执实验不包含在七组脚本中。
- 初次试跑曾在等待确认时超时，另一次未出现首屏。脚本改为等界面标记、等确认期间持续读取 PTY，随后完整七组跑通。额外手动对照也遇到过首屏和补齐时序问题，最终仅将启动等待从 3 秒改为 5 秒，保留开房后的 3 秒窗口。脚本仍依赖终端及官方定时任务的调度，不把一次本机结果作为时延承诺。
- 仅使用临时 Home、合成身份与回环模拟服务。未使用真实 Dot、Pi 或 Orca，未验证跨进程重复调用、引用及图片发送。

## H3a-3 精简版 · 控制 v2 · 2026-12-21

基于 `9cf19a8`，二进制 `runtime/bin/codex-dot-hook-h3a3-v2` 与本轮 debug 目标逐字节相同，arm64 UUID 为 `F12E0F06-56F4-3AC2-9BF2-98071E34E6B5`。早期 `codex-dot-hook-h3a3` 使用旧的双响应约定。

- 删除独立的 `hook_send.rs`、待确认表、控制端去重、发送超时和历史扫描。复用官方发送队列。两个 socket 共用 JSONL 写入。相对 H3a-2 未增加官方挂点。仅变更已有 Hook 的停放通知和 Unix 事件参数。
- Dot 专项 96/96，完整 TUI 7262 通过、10 跳过。两次连续发送在官方队列同时保留时，分别取到各自的请求 ID。另验停放后拒绝派发、引用无效时不写重试草稿、消息格式错误和本人 ID 投影。Rust 格式、Cargo 工作区清单、Ruff 及文档示例检查通过。开发版链接器仍提示异常展开表较大。
- 离线对照使用合成登录、独立临时目录和回环服务。真实主房间另见下节。
- 首次七组 PTY 对照在第五组提交 `/dot` 后没有看到首屏，未观察到开房请求，原因未确定。同一构建和脚本完整重跑通过，未调整断言。五组只读 `MATCH`，每组消息读取 8 次、WebSocket 连接 2 次、提交 0 次。
- 双通道和仅控制写入组各读取消息 10 次、连接 2 次、提交 4 次。复用调用 ID 的两次普通文字得到不同请求 ID。第二次暂缓 HTTP 响应时仍可查询。另两次引用 m7，核对嵌套回复和错误回包后的草稿恢复。双通道组核实 m5、m6、m8 及迟到的 m9 均能按官方请求 ID 关联，m7 为独立 Dot 来信。

## H3a-3 真实主房间 · 2026-12-21

使用上节 v2 构建、WorkSSD 既有 `runtime/home` 与 `runtime/cache`、`--no-daemon` 和两个临时 Unix socket。该目录与系统 Codex 分开，与本机原版对照共用，按次启动。两次均核对开房前查询为空、首帧与控制端的房间和代次相符。第一次仅探测，2.604 秒收到首帧，未发送。第二次首帧 2.998 秒。主房间保留两条本人消息与两条 Dot 回信。

以下为单次实测，从控制端提交开始计时，单位为秒。读位置取 `dot_read_at` 首次变化，输入取首个非空 `typing`。

| 操作 | 入队响应 | 本人回显 | 读位置变化 | 输入 | Dot 回信 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 普通文字 | 0.002 | 1.314 | 1.994 | 3.524 | 7.438 |
| 引用第一条 Dot 回信 | 0.004 | 1.381 | 1.572 | 2.849 | 3.461 |

- 两个不同的官方 `request_id` 均精确匹配本人正文及引用目标。本人回显均未进入 `push_ids`。Dot 两次原样回复唯一标记，均在实时推送中识别。最终快照中四个消息 ID 各出现一次。
- 首条 Dot 回信没有引用本人消息。第二次发送的直接父和根均为首条 Dot 回信，第二条 Dot 回信直接引用第二次提交。测试按唯一标记核对，普通对话缺少显式引用时，调用方不能仅按时间推定归属。
- 发送前已连续观察到 `working`，等待 50 秒后仍为该状态，未见输入提示。两次收发均正常。停放后收到 `dot.inactive`，房间查询为空。发送测试进程退出码 0，临时 socket 已清理。没有实测图片、Pi 或多客户端并发。

## H3b 合并初验 · 2026-12-21

基于 `e9a5dc0`，复核前初验构建的 arm64 UUID 为 `809527A3-AD47-3927-B8B3-3B7769467CA1`。沿用 H2 与控制 v2，未增加官方事件挂点。前一版临时 PNG 导出实验已移除。

- Dot 专项 96/96，完整 TUI 7262 通过、10 跳过。图片专项由下述 PTY 回环测试覆盖。Rust 格式、工作区清单、Ruff、文档示例均通过。开发版链接器仍提示异常展开表较大。
- 两版以 `--no-alt-screen` 接收纯图、图文和同名多附件，未请求时均无文件请求。实验版按 ID 选择蓝色 JPEG、红色 PNG，核对文件格式、480×240 尺寸、色块及含空格的绝对路径。非图片不请求内容，缺目录报告写入失败。模拟服务暂缓最后一张图的内容响应，停放即收到 `stale_room`，可查询空房间，原目录清空。消息提交为零。
- 真实主房间使用 WorkSSD 既有 `runtime/home`、`runtime/cache`、独立临时 socket 与图片目录。运行本节构建，开启事件与下载，关闭发送，使用 `--no-daemon --no-alt-screen --enable tui_dots`。从提交 `/dot` 到首帧 2.626 秒，20 条消息。按前台房间和代次选择 H1 测试的既有纯图回信。从发送控制请求到收到路径 1.245 秒。按路径解码 PNG，384×256、2316 字节，左蓝右红。停放后房间为空、文件已释放，进程退出码 0。仅一次采样，无新消息。未联调 Pi、Orca 或图片发送。
- 另用一次性回环脚本同时打开图片和发送能力。用 `pulldown-cmark` 解析含空格的两个真实临时路径，成功打开 JPEG 与 PNG。关闭控制连接后两份文件均已释放。未在该次试验中发送消息。
- 常规七组 PTY 首轮在第五组等待房间首屏超时，未观察到 Dot 请求，原因未确定。同一构建和脚本完整重跑通过。五组只读 `MATCH`，每组消息读取 8 次、WebSocket 连接 2 次、提交 0 次。双通道和仅控制发送组分别读取 10 次、连接 2 次、提交 4 次，均核对了入队 ID、嵌套引用与迟到回显。

## H3a 与 H3b 复核修订 · 2026-12-22

修订构建 `runtime/bin/codex-dot-hook-h3b`，arm64 UUID 为 `BFE5CBA3-EB30-3133-B09B-4AD9CD79665A`。沿用原控制通道和官方引用逻辑。此次只用合成账号和回环服务，上节真实取图数据来自初验构建。

- Rust 夹具把子消息只放入回复线程。控制发送入队后直接父 ID 为子消息，根 ID 为主列表中的父消息。缺失目标仍不会生成重试草稿。
- 一次性 PTY 对照让主列表只含 m1 和 m3，进入 Replies 后才载入 m2。引用 m2，初验版返回 `reply_unavailable`，修订版仅发一次 POST，直接目标为 m2。加入 `metadata` 后，初验版先报 `invalid_params`，修订版可发送，服务端不含该字段。
- `--images` 通过。服务端暂缓内容响应，停放后原命令返回 `stale_room`。恢复后连续发送下载和查询，顺序收到路径与房间。再次暂缓下载并关闭控制端，1 秒后目录为空，模拟服务仍未放行。断连观察复用原有异步读取，没有后台探测任务。
- Dot 专项 96/96，完整 TUI 7262 通过、10 跳过。常规七组 PTY 通过，五组只读 `MATCH`，两组发送各 4 次 POST。房间查询覆盖含换行正好 4096 字节的请求，返回超过 4096 字节的完整响应。格式、工作区清单、Ruff 和文档示例检查通过。开发版链接器仍提示异常展开表较大。

## H3c-1 验收 · 2026-12-22

基于 `e395f9d`，WorkSSD 实验构建 `runtime/bin/codex-dot-hook-h3c1`，arm64 UUID `862E195C-CAB6-3917-97EB-AA8BCE13E165`。未增加 TUI 事件、上传接口或 H2 字段。

- Dot 专项 97/97，完整 TUI 7263 通过、10 跳过。Rust 用例区分上传尝试和发布 ID，检查图注及附件。常规七组 PTY 通过，五组只读 `MATCH`，两组发送各 4 次 POST。`--images` 通过。
- `--upload` 通过。先拒绝双图，再分别发送无正文 PNG 和附原文 JPEG。每次只有一次文件上传和一次消息提交。回环服务核对文件名、MIME、480×240 尺寸、色块、空正文或含空白与占位符字样的原文。正文无路径。提交 ID、幂等标识及 H2 本人回显与入队 ID 一致，文件 ID 对应，未标成 Dot 来信。脚本等待响应时持续读取 PTY，避免进度刷新阻塞终端。
- 一次性回环复测用带文字的缺失图片路径。H3b 开启发送时握手无发图标记，返回 `invalid_params`。H3c-1 只读返回 `unknown_method`，开启发送时先返回入队 ID。三组随后观察两秒，均无上传或消息提交，房间仍可查询。
- 真实主房间使用 WorkSSD 既有 `runtime/home` 和 `runtime/cache`，与原版分时运行。启动参数为 `--no-daemon --no-alt-screen --enable tui_dots`，开启事件、控制、发送及按需下载。生成两张 768×512 合成图，每张绘制随机六位数和两块颜色。文件名和消息文字不含答案。各发一次，按本人回显的文件 ID 下载并解码核对尺寸与色块。

| 消息 | 首帧 | 入队 | 本人回显带附件 | 下载并核对像素 | Dot 回信 |
| --- | ---: | ---: | ---: | ---: | --- |
| PNG 纯图，左红右蓝 | 2.489 | 0.001 | 5.134 | 11.370 | 重开后确认 Dot 收到图片并询问处理意图。未测得回信时间 |
| JPEG 附文字，左绿右黄 | 2.844 | 0.001 | 4.649 | 5.895 | 13.029 秒，正确读出随机数字与左右颜色 |

首帧从打开 `/dot` 计时，其余各列从发出 `message.send` 累计，单位为秒。上传完成没有单独时间戳。首次脚本等待取图时暂停读取 H2，随后只读到半行 JSON。重开后用独立线程读事件，核对原回信，未重发纯图。第二次停放后检查了临时文件释放。纯图仅验证对端确认收到，图文另验证对端识图。没有测试多图、上传中断、重试换图、Pi 或 Orca。

## H3c-2 验收 · 2026-12-22

基于 `d2f0aad`，初验构建的 arm64 UUID 为 `4F824B7B-8D33-35CB-9067-98FC23C92F40`。产品改动仅在 `hook_control.rs`。官方输入框在 `chatwidget/input_flow.rs` 限制张数，Hook 从入队入口进入，直接引用相同常量。未改官方发送、上传、进度或重试。

- 使用合成账号、临时 Home 与回环服务。`--upload` 先传包含空路径的数组，得到 `invalid_params`。再发 PNG、附文字 JPEG 和蓝色 JPEG 加红色 PNG。核对各图解码色块、文件名、MIME、消息正文、发布 ID、附件及本人回显顺序。
- 最后一组先接收蓝图，再对第二张返回 404。控制端已收到一个入队 ID，TUI 显示第二张上传失败，控制查询仍可用。整个专项共 6 次文件 POST 和 3 次消息 POST，失败组未发出正文或单张图片。
- 一次性边界复测将双图换成蓝红交替的 10 张，重复路径与顺序保留，消息只提交一次。11 张在入队前被拒绝。`--images` 收图回归通过。没有向真实房间发送消息。
- 另用一次性回环请求复测既有的请求行上限。1000 个汉字与 10 个各 100 字节的路径合成 4187 字节 JSONL，控制连接结束，未触发上传和消息提交。H2 仍能收到新推送。下节记录移除该限制后的复测。
- 常规七组 PTY 通过，五组只读 `MATCH`，两组发送各 4 次提交。用 `d2f0aad` 的脚本和 `codex-dot-hook-h3c1` 复测，单图成功，双图被拒绝。
- Dot 专项 97/97，完整 TUI 7263 通过、10 跳过。Rust 格式、工作区清单、Ruff 与文档示例通过。开发版链接器仍提示异常展开表较大。

### H3c-2 移除控制请求行上限 · 2026-12-22

`runtime/bin/codex-dot-hook-h3c2` 更新为 arm64 UUID `8EFC3E5E-46EE-3A58-8051-60F511C98D5F`。控制 v2 沿用 JSONL 和原握手。每条请求读取至换行，处理结束即释放本行缓冲。未结束的长行会在收到换行或断开前持续占用内存。官方图片数量和上传规则保持原样。

- 一次性回环对照发送相同格式的 4187 字节请求，正文为 1000 个“图”，附 10 条各 100 字节的本地路径。初验版断开，无文件或消息提交。修订版在首个汉字的 UTF-8 编码中间及第 4096 字节处分段写入，最后一段紧跟房间查询。10 张图片按序上传，只有一次消息提交。正文、发布 ID 和本人回显的附件顺序一致。同一连接连续两次查询成功。
- Rust 用例发送含 4096 个汉字的握手 ID，紧接房间查询，核对完整 ID 与后续响应。原分段、错误恢复和末行缺换行测试保留。常规 PTY 使用 8192 字符的查询 ID，`--upload` 的双图图注包含 1500 个汉字及标点。`--upload`、`--images` 通过。仅用合成账号和回环服务。
- 另用一次性回环脚本分段发送带 128 KiB 元数据的房间查询，中途停放房间。查询返回空房间，紧随其后的大段非法 JSON 返回 `invalid_json`。恢复前台后同一连接查询成功。最后发送缺少换行的长消息并关闭写端，未触发上传或消息提交。
- 修订版 Dot 专项 97/97，完整 TUI 7263 通过、10 跳过。常规七组 PTY 通过，五组只读 `MATCH`，两组发送各 4 次提交。Rust 格式、工作区清单、Ruff 与文档示例检查通过。
