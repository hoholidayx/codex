# Dot TUI Hook · H1

2026-12-21，个人分支 `codex-dot`，上游对照 `f3db171`。仅 Unix 交互式 TUI。用户仍在终端使用 `/dot`、`/agents`。不启动独立的 Dot 协议进程，也不改变 App Server 方法。

## 挂点和边界

[业务挂点](../codex-rs/tui/src/app/dots/mod.rs)在 `App::handle_dot` 的公共尾部。官方事件分支执行完成，现有读取、回复视图及链接解析已调度后，调用 [State::observe](../codex-rs/tui/src/app/dots/hook.rs)。异步操作完成会产生后续事件。提前返回的分支不经过该挂点。没有修改传输层、重连、历史合并、已读、发送、预览、终端绘制或 Cargo 配置。

只在当前 widget 与前台房间 ID 相同且历史为 `Presented` 时观察，复用 `Room::is_visible`。不遍历停放的房间。终端仍可能按官方逻辑发送已读或输入心跳，Hook 不额外向服务发请求。当前无法由外部指挥客户端或获知可靠的视图关闭、发送结果及新消息来源。

## 启用

先由本机接收方在用户私有目录创建绝对路径的 Unix stream 监听 socket。自编译 TUI 仅在第一次满足前台条件时读取 `CODEX_DOT_HOOK_SOCKET`，未设置或相对路径均关闭。连接尝试一次，接收端断开后放弃输出，TUI 继续运行。重开实验 TUI 才会重新连接。socket 文件由接收方清理。不要把变量设为全局环境。

WorkSSD 上的 `runtime/bin/codex-dot-hook` 是直接编译的 CLI。使用时明确指定实验 Home 和缓存，否则遵循 Codex 自身的默认目录规则。下面是已有独立登录和接收端时的手动启动示例。真实房间会触发官方联网行为。

```sh
root=/Volumes/WorkSSD/projects/codex/runtime
CODEX_HOME="$root/hook/home" XDG_CACHE_HOME="$root/hook/cache" \
  CODEX_DOT_HOOK_SOCKET="$root/hook/events.sock" \
  "$root/bin/codex-dot-hook" --no-daemon --enable tui_dots
```

回退时退出实验 TUI，去掉变量，按原方式使用 `runtime/bin/codex-dot` 或系统 CLI。保留基线 `codex-dev`。旧 `dot-native` 已停止，历史实现可查 `acbdfd0`。

## 输出

客户端单向写入 UTF-8 JSONL，每行一个当前视图。没有握手、RPC 输入、落盘队列或额外的网络监听。示例为合成数据。

```json
{"version":1,"event":"dot.snapshot","dot_id":"dot","room_id":"room","generation":"1e61e9ea-9e7c-4ee0-be9b-3bba6fb49be8","activity":null,"typing":null,"viewer_read_at":null,"dot_read_at":null,"messages":[{"id":"m1","author":"dot","created_at":"2026-01-01T09:00:00Z","updated_at":null,"text":"hello","reply_to":null,"reply_root":null,"files":[]}]}
```

- `generation` 来自官方房间实例。首帧包含已载入历史，按房间和消息 ID 对照。每帧覆盖当前观察结果。不要按行追加到聊天历史，或用缺行判断删除。
- `author` 为 `self` 或 `dot`。正文可为空，换行按 JSON 转义。回复关系只含消息 ID。文件仅提供可空的 `id`、`name` 和 `mime_type`，无下载链接或图像字节。此版本不投影任务卡片、反应或附件进度。
- `typing` 为空或含 `text`、`emoji` 的对象。`activity` 为官方标签或空值。已读时间来自官方当前状态。没有额外推断。
- 在 TUI 任务上选取消息的共享引用，跳过相同的内部视图。后台任务序列化和写 socket。Tokio watch 合并尚未发送的更新，慢读时中间状态可能缺失。内部消息变化也可能产生相同的 JSON。切换房间不会撤回已排队的旧帧。没有可靠交付保证。
- 每帧可能含完整的已加载正文。仅交给当次交互的接收方。首版未验证长历史开销、多账号切换和绑定生命周期。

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
  unset NO_COLOR CODEX_DOT_HOOK_SOCKET
  mkdir -p "$HOME" "$CODEX_HOME" "$XDG_CACHE_HOME"
  python3 -IB .github/scripts/verify_cargo_workspace_manifests.py
  cd codex-rs
  cargo rustc --locked -p codex-cli --bin codex -- -Cdebuginfo=0
  just test -p codex-tui --locked --retries 0 -E 'test(app::dots::) | test(dot::)'
  just test -p codex-tui --locked --retries 0
  python3 -IB ../scripts/dot_hook_compare.py "$CODEX_DOT_RUNTIME/bin/codex-dev" "$CARGO_TARGET_DIR/debug/codex"
)
```

[三组对照脚本](../scripts/dot_hook_compare.py)只允许被测 CLI 访问回环服务及指定的本地 socket。依次运行原版、实验版关闭、实验版开启。订阅确认在首屏后发出，避免和官方首次重试同时触发。对比版本、App Server 初始化、子进程、Dot 请求计数及分页参数。插件轮询和账号刷新按定时任务运行，不纳入次数比较。全套测试还可能在仓库内生成 nextest 报告和临时编辑器文件，核对后清理本次产物。

## H1 离线验收记录

- 构建成功，安装副本与 debug 目标逐字节相同，arm64 UUID 为 `C8FB243C-BB2F-3395-91D6-44AD55D68651`。开发版链接器提示异常展开表超过 16 MiB。Rust 格式、工作区清单和对照脚本 Ruff 检查通过。
- Dot 专项 85/85，含 84 项既有回归和一项 Hook 测试。完整 TUI 套件 7251 通过、10 跳过。
- 三组对照 `MATCH`。每组主 Dot、目录各一次，房间信息 5 次、消息读取 7 次，含一次 `after=m1`。WebSocket 两次（初连及一次故意断线后的重连），输入心跳一次，发送消息零次。三次进程抽查均无额外子进程。
- 仅开启组取得快照。m1 首屏后只推 m3，官方历史补回 m2。断线重连后仅 HTTP 提供 m4。快照最终按 m1、m2、m3、m4 排列。接收端关闭后仍可进入 `/agents`。未使用真实凭据、真实房间、Pi 或 Orca。

## H1 真实主房间验证 · 2026-12-21

使用上面记录的 arm64 构建、WorkSSD 已登录的 `runtime/home`、`runtime/cache` 和 `--no-daemon`。本次复用此前原版验证的个人实验 Home，与系统 Codex 目录分开。两次启动依次执行。临时 PTY 驱动官方界面，接收端在私有临时目录监听，只在内存中比较快照。真实主房间保留 3 条本人提交和 4 条 Dot 回信。未改登录、系统 CLI 或 Orca 设置。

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
