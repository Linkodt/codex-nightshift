<div align="center">
  <img src="docs/assets/banner.svg" alt="Codex NightShift — 把将要过期的额度变成代码" width="100%">

  <h1>Codex NightShift</h1>

  <p><b>在你睡觉时，把将要过期的 Codex 额度变成有用的代码 —— 并且在重置之前停下来。</b></p>

  <p>
    <a href="https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml"><img src="https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <a href="https://github.com/Linkodt/codex-nightshift/releases/tag/v0.1.0"><img src="https://img.shields.io/github/v/release/Linkodt/codex-nightshift?color=7aa2ff&amp;label=release" alt="Release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-7aa2ff.svg" alt="License: MIT"></a>
    <img src="https://img.shields.io/badge/Rust-2021-f6c453.svg" alt="Rust 2021">
    <a href="#测试"><img src="https://img.shields.io/badge/tests-68%20passing-63e6c5.svg" alt="68 tests passing"></a>
  </p>

  <p>
    <a href="#快速开始">快速开始</a> ·
    <a href="#工作原理">工作原理</a> ·
    <a href="#默认调度策略">调度策略</a> ·
    <a href="#安全边界">安全边界</a> ·
    <a href="#命令行">命令行</a> ·
    <a href="#文档地图">文档</a> ·
    <a href="README.md">English</a>
  </p>
</div>

---

大多数 Codex 额度都悄悄过期了。每周窗口眼看就要重置，还剩 60%；5 小时窗口马上刷新；偶尔
OpenAI 还会送出一次全量重置。与此同时，TODO 列表越来越长，而电脑整夜都在睡觉。

**Codex NightShift** 是一个本地优先的调度器：它判断今晚值不值得花 Codex 额度，把排队的编程
任务放进隔离的 git worktree 里运行，并且**在额度重置之前停下来**，让第二天的你拥有一个全新、
未被使用的额度窗口。早上醒来，你会看到一份报告。

> **重点不是“整夜疯狂烧 token”。** 而是知道 AI **什么时候**应该工作、**可以花多少**额度、
> **什么时候必须停下来**。

> **状态 · v0.1.0 — 早期版本，本地优先，CLI + 本地 Dashboard。** 已用模拟的额度/重置事件和
> 假 agent 测试，见[测试](#测试)。在指向真实仓库之前，请先读[安全边界](#安全边界)。

## 功能速览

| | 能力 | 你能得到什么 |
|:--:|---|---|
| 📊 | **本地额度** | 通过 Codex app-server JSON-RPC、会话文件、SleepyToken 或快照文件读取额度：套餐、5 小时与每周窗口、重置时间、限流状态。缺少的窗口就显示为缺失，绝不编造。 |
| 🔔 | **重置情报** | 区分*官方确认的定时重置*、*官方时间模糊的预告*、*第三方预测*、*已经落地*和*未公布*的重置、*赠送的重置卡*。读取 GPT Resets 状态源，也接受你自己的 JSON 导入。 |
| 🧭 | **可见的策略** | 确定性的调度器会解释今晚跑不跑、为什么、每周保留多少额度，以及计划什么时候停。 |
| 🛡️ | **额度守卫** | 持续检查剩余额度、重置时间变化、used% 突降、新窗口、账号变化与数据过期。停止时：不再派发 → 终止 agent → 任务放回队列 → 记录原因。 |
| 🌿 | **隔离执行** | 每个任务一个 git worktree 与分支。默认使用 Codex CLI，可选 SleepyToken 适配器。只做本地 commit —— 绝不自动 push、merge 或开 PR。 |
| 🌅 | **早间报告** | 触发原因、额度前后变化、时长、每个任务的结果、diff 统计、测试输出、停止原因 —— Markdown 加一份 JSON 会话记录。 |
| 🏠 | **本地优先** | 没有云服务，不需要额外 LLM API key，不强制 Docker，没有遥测。可选的 dashboard 只绑定 `127.0.0.1`。 |

<div align="center">
  <img src="docs/assets/dashboard.png" alt="Codex NightShift 本地 Dashboard：每周剩余额度、今晚计划、额度窗口、重置时间线、任务队列与最新早间报告" width="100%">
  <br>
  <sub><b>本地 Dashboard。</b> 一眼看清额度、今晚的决定、重置时间线、任务队列与最新报告。</sub>
</div>

## 工作原理

<p align="center">
  <img src="docs/assets/architecture.svg" alt="架构：本地额度、重置与任务信号输入确定性调度器，再由带守卫的隔离执行器产出早间报告" width="100%">
</p>

额度（Codex app-server → 会话文件 → SleepyToken → 快照文件）和重置信号（GPT Resets 状态源或
你自己的 JSON 导入）输入一个确定性的调度器。它把策略应用到与今晚窗口匹配的最具体场景上，
确定每周保留额度并算出最早的停止截止时间。runner 随后在隔离 worktree 中逐个执行任务，
guard 全程看守。即使计划是跳过，也会写出早间报告。模块图见
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 一晚的流程

<p align="center">
  <img src="docs/assets/night-timeline.svg" alt="一晚时间线：23:30 到 04:30 的受守卫工作、30 分钟安全缓冲、05:00 每周重置并保护新额度；任一守卫触发即按最早者停止" width="100%">
</p>

<details>
<summary><b>守卫触发条件（文字版）—— 最早的那个生效</b></summary>

- 你的起床时间（夜间窗口结束）；
- 预期重置时间 − 安全缓冲（默认 **30 分钟**）；
- 每周剩余额度到达保留阈值；
- 目标每周重置提前落地 / 重置时间变化 / used% 突降 / 出现新窗口；
- 最大会话时长；
- `nightshift stop`（或 `STOP` 文件）、额度数据过期或不可用、账号变化；
- 你开始活动，或另一个 Codex 进程启动（调度门禁）。

</details>

完整规则、边界情况和限制见 [docs/SCHEDULING.md](docs/SCHEDULING.md)。所有配置都在 TOML 里。

## 默认调度策略

默认夜间窗口是 `23:00–07:30`（`timezone = "system"`）。调度器把策略应用到与今晚匹配的最具体
场景上。默认值：

| 即将到来的这一晚的情况 | 默认行为 | 每周保留 |
|---|---|---:|
| 最近 12 小时内已经发生了新一轮重置 | **跳过** —— 保护新额度 | 100% |
| 官方确认了具体时间、且覆盖你的套餐的自动重置 | **执行** | 10% |
| 官方预告会重置，但没有具体时间 | 跳过（需主动开启） | 30% |
| 普通的每周额度重置窗口落在夜里 | **执行** | 5% |
| 只有 5 小时短期窗口刷新 | 跳过 | 100% |
| 只有第三方概率预测 | 跳过 | 100% |
| 普通工作日，没有预期重置 | 跳过 | 100% |

默认策略是保守的：第三方预测不是官方承诺，赠送的重置卡不是自动刷新，普通的 5 小时窗口刷新
也绝不当成每周重置。完整规则、边界与限制见 [docs/SCHEDULING.md](docs/SCHEDULING.md)。

## 和 SleepyToken 的区别

[SleepyToken](https://github.com/erkamyaman/sleepytoken) 是一个很棒的前作：读取各 agent 额度、
提出想法，并在剩余额度上跑到某个时间点。Codex NightShift 更专注在它前面的那个“决策”上：

| | SleepyToken | Codex NightShift |
|---|---|---|
| 核心问题 | 在某个时间之前，去哪里花掉剩余 token？ | 今晚值得花吗？花多少？必须什么时候停？ |
| 额度来源 | 多 agent 的 CLI 额度 | Codex app-server / 会话文件 / SleepyToken / 文件 |
| 重置情报 | — | 官方确认 / 模糊预告 / 第三方预测 / 已落地 / 重置卡，并保留来源署名 |
| 停止逻辑 | 时间、保留额度、自定义 stop 命令 | 截止时间、重置检测、保留额度、数据过期、账号变化、时长、用户停止中的最早者 |
| 产出 | Morning report | Morning report + JSON 会话记录 + 可选本地 dashboard |
| 隔离 | 可选 git worktree | 每个任务独立 worktree，且**只做本地 commit** |

它们是互补的：NightShift 可以读取 `sleepytoken status --json` 的额度，也可以选用 SleepyToken
作为执行器；默认直接调用 Codex CLI。NightShift 不会自动发现或凭空生成任务；调用 SleepyToken
时会 pin 一个真实任务并限制只跑一个。

## 安装

**要求：** Rust（stable）与 git。真实运行时需要已安装并登录的 Codex CLI；SleepyToken 可选。

**预编译二进制** —— macOS arm64、macOS Intel、Linux x86_64：

[macOS arm64](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-aarch64-apple-darwin.tar.gz) ·
[macOS Intel](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-x86_64-apple-darwin.tar.gz) ·
[Linux x86_64](https://github.com/Linkodt/codex-nightshift/releases/download/v0.1.0/nightshift-x86_64-unknown-linux-gnu.tar.gz)

**从源码安装：**

```bash
git clone https://github.com/Linkodt/codex-nightshift.git
cd codex-nightshift
cargo install --path . --locked
```

或者只本地构建：

```bash
cargo build --release
./target/release/nightshift --help
```

## 快速开始

```bash
nightshift init                    # 生成配置、状态目录，并在当前目录写一个示例 TODO.md

nightshift doctor                  # 检查工具、额度源、重置源和状态
nightshift plan                    # 今晚跑不跑？为什么？准备什么时候停？
nightshift add "给计费超时路径补一个测试" --repo ~/code/my-app --priority P0 --max-minutes 45
nightshift plan
nightshift run --dry-run           # 只展示计划，不启动 agent
nightshift run                     # 在隔离 worktree 中实际执行
nightshift report                  # 查看最新一份早间报告
```

用**纯 fixture** 做一次完整调度 dry-run（不消耗真实额度、不联网、不启动 agent）：

```bash
nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json plan
```

这个 fixture 是一个普通的每周重置之夜。队列为空时调度器会正确给出 `no_tasks`；先添加一个
任务，计划就会变成 RUN（23:30–04:30，每周保留 5%，05:00 重置，缓冲 30 分钟）：

```bash
nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json add "试跑 fixture" --priority P1

nightshift --now 2026-12-29T23:30:00+08:00 \
  --quota-file examples/quota-snapshot.sample.json \
  --resets-file examples/reset-events.sample.json plan
```

其他可选命令：

```bash
nightshift daemon start             # 后台守护：定期评估，计划说跑就跑
nightshift daemon stop
nightshift dashboard                # http://127.0.0.1:8787
nightshift monitor --watch 60       # 终端里持续查看额度和重置状态
nightshift stop                     # 紧急停止：终止当前 agent，并把任务放回队列
```

## 命令行

| 命令 | 作用 |
|---|---|
| `nightshift init` | 创建配置、状态目录和示例 `TODO.md` |
| `nightshift status` | 当前额度、重置事件、今晚的决策 |
| `nightshift doctor` | 诊断：工具、额度源、重置源、状态 |
| `nightshift monitor [--watch N]` | 打印额度与重置状态，可按秒刷新 |
| `nightshift plan` | 完整解释今晚计划与停止条件 |
| `nightshift run [--dry-run] [--executor codex\|sleepytoken]` | 执行计划（或只记录） |
| `nightshift stop` | 写入停止请求并通知正在运行的 agent |
| `nightshift tasks` / `nightshift add ...` | 列出任务 / 添加任务（repo、优先级、最长分钟数、依赖） |
| `nightshift report [--list] [--file PATH]` | 最新 / 历史早间报告 |
| `nightshift config show\|path\|init\|validate` | 查看或校验配置 |
| `nightshift logs [--list] [--lines N] [--file PATH]` | 查看日志 |
| `nightshift daemon start\|stop` | 管理后台守护进程 |
| `nightshift dashboard [--port N]` | 仅本地的 Web Dashboard |

全局参数：`--config PATH`、`--state-dir PATH`、`--now RFC3339`、`--quota-file PATH`、
`--resets-file PATH`、`--assume-idle`、`--json`。

`--assume-idle` 表示把本机视为空闲、没有其他 Codex 在运行；与 `--now` 和 fixture 文件一起用
可做确定性预演。不加它时，用户仍在操作电脑或另一个 Codex 正在运行会阻止执行。

每次 `plan` 都会回答：当前额度、下一个可能的重置时间及来源、今晚是否执行及原因、计划开始/停止
时间、保留策略，以及将要执行的任务。

## 配置

`nightshift init` 会写入 `~/.nightshift/config.toml`（或 `$NIGHTSHIFT_HOME/config.toml`）。每个字段
与默认值见 [docs/configuration.md](docs/configuration.md)，带注释的样例见
[examples/config.example.toml](examples/config.example.toml)。几个关键项：

```toml
timezone = "system"                  # 或 "Asia/Shanghai"

[night]
start = "23:00"
end = "07:30"

[scheduler]
safety_buffer_minutes = 30
max_session_minutes = 480
short_window_reserve_percent = 5.0
minimum_pending_tasks = 1

[scheduler.policies.normal_weekly_reset]
enabled = true
weekly_reserve_percent = 5.0

[scheduler.policies.confirmed_reset]
enabled = true
weekly_reserve_percent = 10.0

[scheduler.policies.vague_official_reset]
enabled = false
weekly_reserve_percent = 30.0

[quota]
source = "auto"                      # auto | app_server | session_files | sleepytoken | file
max_age_minutes = 15
poll_seconds = 60

[executors.codex]
bin = "codex"
sandbox = "workspace-write"
network_access = false
```

状态保存在 `$NIGHTSHIFT_HOME`（默认 `~/.nightshift`）：`tasks.sqlite`、`reports/`、`sessions/`、
`logs/`、`progress/`、`worktrees/`、`cache/`、`STOP`、`run.lock`、`daemon.pid`。

## 安全边界

| ✅ 默认允许 | ⛔ 默认不会自动做 |
|---|---|
| **在它自己的隔离 git worktree** 里编辑文件（分支 `nightshift/<日期>/<任务 id>`） | 自动 push 分支、合并 main、开 PR/MR、发布、部署或修改生产环境 |
| 在 agent 运行过程中执行测试、构建和文档生成 | 读取无关敏感信息、联系第三方、回复 issue |
| 有改动时做一次**本地** commit | 删除你原来的工作区 |
| 使用 Codex 沙箱执行器，并默认禁用网络 | 自动兑换重置卡、购买额度、切换账号，或使用 API key / 付费额度 |
| — | 自动发现并执行你从未批准过的任务 |

Codex 执行器使用 `--sandbox workspace-write`，并默认禁用网络。执行器适配器也支持 SleepyToken
（`sleepytoken run … --agents codex --max-tasks 1`），但默认使用 Codex CLI。worktree 隔离是安全
边界，**不是完整的安全沙箱**：对含密钥或敏感数据的仓库使用前，请读
[隐私与安全文档](docs/PRIVACY_SECURITY.md)。

**诚实的限制：** 轮询额度和正在进行的请求可能造成轻微超出。NightShift 从不承诺“绝对零超出”。
它读取公开数据，来源延迟或错误时会受影响；预测会明确标注为预测。这是 v0.1，经过测试的是 CLI
和本地 dashboard。

## 测试

```bash
cargo test              # 68 个测试：33 个单元 + 22 个调度场景 + 9 个审计回归 + 4 个假 agent 端到端
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

测试不消耗真实额度：使用模拟时钟、fixture 额度和重置事件，以及一个假 shell “agent”。22 个场景
测试对应 [docs/TESTING.md](docs/TESTING.md) 里的验收清单。另见 `tests/scenarios.rs`。

## 路线图

| v0.1.0 已交付 | 后续 |
|---|---|
| 调度器与额度守卫 | 任务候选自动发现（Codex 历史、笔记、GitHub Issues、`TODO` / `FIXME`、Obsidian、Apple Reminders），需明确开启 |
| 额度来源与重置追踪 | 更多执行器：Claude Code、Gemini CLI、OpenCode |
| 任务队列、worktree 与本地 commit | macOS 菜单栏 app、launchd 安装器、Homebrew tap |
| Codex + SleepyToken 执行器、daemon、早间报告、本地 dashboard | dashboard 更丰富的额度历史/趋势视图、Windows 验证 |

## 文档地图

| | 文档 | 内容 |
|:--:|---|---|
| 📐 | [架构](docs/ARCHITECTURE.md) | 模块图、数据流、存储布局 |
| 🕒 | [调度](docs/SCHEDULING.md) | 场景匹配、保留额度、守卫规则、边界情况 |
| 🔒 | [隐私与安全](docs/PRIVACY_SECURITY.md) | 信任边界、哪些数据会离开本机、安全模型 |
| ⚙️ | [配置](docs/configuration.md) | 每个字段及其默认值 |
| 🧪 | [测试](docs/TESTING.md) | 22 个验收场景及如何验证 |
| 🤝 | [参与贡献](CONTRIBUTING.md) · [AGENTS.md](AGENTS.md) · [安全报告](SECURITY.md) | 如何贡献、AI agent 指南、如何报告漏洞 |

## 致谢

- 重置事件数据：**Data from [GPT Resets](https://gpt-resets.com/) (CC BY 4.0)**。CLI 和 dashboard
  展示重置数据时都会显示署名。
- [SleepyToken](https://github.com/erkamyaman/sleepytoken)：展示了如何把剩余额度花在真实工作上；
  NightShift 在你开启时会使用其 `status --json` 输出和 runner。
- [OpenAI Codex CLI](https://github.com/openai/codex)：app-server 额度 API、JSONL 会话格式和非交互
  执行器。

## 参与贡献

欢迎 issue 和 PR。先看 [CONTRIBUTING.md](CONTRIBUTING.md) 和 [AGENTS.md](AGENTS.md)；安全问题请按
[SECURITY.md](SECURITY.md) 处理。

## 许可证

[MIT](LICENSE) © 2026 Linkodt
