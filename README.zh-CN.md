<div align="center">
<img src="docs/assets/banner.svg" alt="Codex NightShift 横幅 — 把将要过期的额度变成代码" width="100%">

# Codex NightShift

**让你睡觉时，把将要过期的 Codex 额度变成有用的代码。**

[English](README.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml/badge.svg)](https://github.com/Linkodt/codex-nightshift/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-7aa2ff.svg)](LICENSE)

</div>

---

大多数 Codex 用户的额度都被浪费了：每周额度快重置了，还剩下 60%；5 小时额度快刷新了；
偶尔 OpenAI 还会送出一次全量重置；TODO 列表却在不断变长，而电脑整夜都在睡觉。

**Codex NightShift** 是一个本地优先的调度器：它判断今晚的值不值得花 Codex 额度，把排队的编程
任务放进隔离环境里运行，并且**在额度重置之前停下来**，让你第二天在工作时间有一个全新的、没被动过
的额度窗口。早上你会收到一份夜间报告。

> 核心不是"整夜疯狂烧 token"，而是知道 AI **什么时候**应该工作、**可以花多少**额度、**什么时候
> 必须停下来**。

> **状态：v0.1.0 — 早期版本，本地优先的 CLI + 本地 Dashboard。** 已用模拟的额度/重置事件和假
> agent 做过测试，见[测试](#测试)。在指向真实仓库之前，请先看安全边界。

## 功能

- **本地读取 Codex 额度** — 通过 Codex app-server JSON-RPC、Codex 会话文件或 SleepyToken。显示
  套餐、5 小时窗口、每周窗口、重置时间与限流状态。缺少的窗口就显示为缺失，绝不编造。
- **理解重置事件** — 读取 GPT Resets 状态源（CC BY 4.0）并归一化保存：把*官方确认的定时自动
  重置*、*官方时间模糊的预告*、*第三方预测*、*已经落地的重置*和*赠送的重置卡*区分开。也支持
  用 JSON 导入你自己已有的事件源。
- **可见的策略表来做决定** — 确定性的调度器会解释今晚*为什么*执行或不执行、每周保留多少额度、
  计划什么时候停。
- **运行期间保护额度** — 守卫持续检查剩余额度、重置时间变化、used% 突变、新窗口出现、账号变化
  与数据过期。目标重置发生时：不再派发新任务 → 通知执行器保存进度 → 终止当前进程 → 记录停止
  原因 → 把未完成任务放回队列 → 等待下一个合适窗口。
- **运行排队任务** — 支持 `TODO.md` 导入和本地 SQLite 任务库。会改代码的任务各自使用独立的
  git worktree / 分支，并且**只做本地 commit**。
- **早上生成报告** — 触发原因、额度前后变化、时长、每个任务结果、diff 统计、测试输出、停止
  原因，全部写入 Markdown。
- **本地运行** — 没有云服务、不需要额外的 LLM API key、不强制 Docker、没有遥测。可选的
  dashboard 只绑定 `127.0.0.1`。

## 一晚的流程

```text
            ┌─────────────────────────┐
            │ 1. 读取额度             │  Codex app-server → 会话文件 → SleepyToken → 文件
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 2. 读取重置事件         │  GPT Resets 状态源 / 你导入的事件
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 3. 规划今晚             │  场景 → 已启用策略 → 保留额度 → 停止时间
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 4. 按顺序执行任务       │  每个任务一个隔离 git worktree → 执行器
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 5. 每次轮询守卫检查     │  额度、重置时间、used%、账号、截止时间、STOP
            └────────────┬────────────┘
                         ▼
            ┌─────────────────────────┐
            │ 6. 早上的报告           │  Markdown + JSON 会话记录；跳过也会写报告
            └─────────────────────────┘
```

## 默认调度策略

调度器会在即将到来的夜间窗口（默认 `23:00–07:30`，时区 `system`）匹配出的最具体场景上应用策略：

| 即将到来的这一晚的情况 | 默认行为 | 每周保留 |
|---|---|---:|
| 最近 12 小时内已经发生了新一轮重置 | **不执行** — 保护新额度 | 100% |
| 官方确认了具体时间、且覆盖你的套餐的自动重置 | 执行 | 10% |
| 官方预告会重置，但没有具体时间 | 不执行（需主动开启） | 30% |
| 普通的每周额度重置窗口落在夜里 | 执行 | 5% |
| 只有 5 小时短期窗口刷新 | 不执行 | 100% |
| 只有第三方概率预测 | 不执行 | 100% |
| 普通工作日，没有预期重置 | 不执行 | 100% |

计划里还包含"在以下条件中最早发生的一个停下来"：

- 你的起床时间（夜间窗口结束）；
- 预期重置时间 − 安全缓冲（默认 **30 分钟**）；
- 每周剩余额度到达保留阈值；
- 目标每周重置提前落地 / 重置时间变化 / used% 突降 / 出现新窗口；
- 最大会话时长；
- `nightshift stop`（或 `STOP` 文件）、额度数据过期/不可用、账号变化；
- 用户开始活动、或另一个 Codex 进程启动（调度门禁）。

完整规则、边界情况和限制见 [docs/SCHEDULING.md](docs/SCHEDULING.md)。所有配置都在 TOML 里。默认
策略是保守的：第三方预测不是官方承诺，赠送的重置卡不是自动刷新，普通的 5 小时窗口刷新也绝不当成
每周重置。

## 和 SleepyToken 的区别

[SleepyToken](https://github.com/erkamyaman/sleepytoken) 是一个很棒的前作：读取各 agent 额度、
提出想法，并在剩余额度上跑到某个时间点。Codex NightShift 更专注在它前面的那个"决策"上：

| | SleepyToken | Codex NightShift |
|---|---|---|
| 核心问题 | 在某个时间之前，去哪里花掉剩余 token？ | 今晚值得花吗？花多少？必须什么时候停？ |
| 额度来源 | 多 agent 的 CLI 额度 | Codex app-server / 会话文件 / SleepyToken / 文件 |
| 重置情报 | — | 官方确认 / 模糊预告 / 第三方预测 / 已落地 / 重置卡，并保留来源署名 |
| 停止逻辑 | 时间、保留额度、自定义 stop 命令 | 截止时间、重置检测、保留额度、数据过期、账号变化、时长、用户停止中的最早者 |
| 产出 | Morning report | Morning report + JSON 会话记录 + 可选本地 dashboard |
| 隔离 | 可选 git worktree | 每个任务独立 worktree，且**只做本地 commit** |

它们是互补的：NightShift 可以读取 `sleepytoken status --json` 的额度，也可以选用 SleepyToken 作为
执行器；默认直接调用 Codex CLI。NightShift 不会自动发现或凭空生成任务；调用 SleepyToken 时会
pin 一个真实任务并限制只跑一个。

## 安装

要求：Rust（stable）、git；真实运行时需要已安装并登录的 Codex CLI；SleepyToken 可选。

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

这个 fixture 是一个普通的每周重置之夜：NightShift 计划 23:30 开始、04:30 停止，保留 5% 每周额度
（每周重置在 05:00，缓冲 30 分钟）。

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
| `nightshift stop` | 写入停止请求（并通知正在运行的 agent） |
| `nightshift tasks` / `nightshift add ...` | 列出任务 / 添加任务（repo、优先级、最长分钟数、依赖） |
| `nightshift report [--list] [--file PATH]` | 最新/历史早间报告 |
| `nightshift config show\|path\|init\|validate` | 查看或校验配置 |
| `nightshift logs [--list] [--lines N] [--file PATH]` | 查看日志 |
| `nightshift daemon start\|stop` | 管理后台守护进程 |
| `nightshift dashboard [--port N]` | 仅本地的 Web Dashboard |

全局参数：`--config PATH`、`--state-dir PATH`、`--now RFC3339`、`--quota-file PATH`、
`--resets-file PATH`、`--json`、`-v`。

每次 `plan` 都会回答：当前额度、下一个可能的重置时间及来源、今晚是否执行及原因、计划开始/停止
时间、保留策略，以及将要执行的任务。

## 配置

`nightshift init` 会写入 `~/.nightshift/config.toml`（或 `$NIGHTSHIFT_HOME/config.toml`）。每个字段的
说明见 [docs/configuration.md](docs/configuration.md)，带注释的样例见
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

默认情况下，任务可以：

- **在它自己的隔离 git worktree** 里编辑文件（分支 `nightshift/<日期>/<任务 id>`）；
- 在 agent 运行过程中执行测试、构建和文档生成；
- 有改动时做一次**本地** commit。

默认情况下，它不会（也不能自动）：

- 自动 push 分支、自动合并 main、自动开 PR/MR、发布、部署或修改生产环境；
- 读取无关敏感信息、联系第三方、回复 issue；
- 删除你原来的工作区；
- 自动兑换重置卡、自动购买额度、切换账号，或使用 API key / 付费额度；
- 自动发现并执行你从未批准过的任务。

Codex 执行器使用 `--sandbox workspace-write`，并默认禁用网络。执行器适配器也支持 SleepyToken
（`sleepytoken run … --agents codex --max-tasks 1`），但默认使用 Codex CLI。worktree 隔离是安全
边界，**不是完整的安全沙箱**：对含密钥或敏感数据的仓库使用前，请读
[隐私与安全文档](docs/PRIVACY_SECURITY.md)。

**诚实的限制：** 轮询额度和正在进行的请求可能造成轻微超出。NightShift 从不承诺"绝对零超出"。
它读取公开数据，来源延迟或错误时会受影响；预测会明确标注为预测。这是 v0.1，经过测试的是 CLI
和本地 dashboard。

## 测试

```bash
cargo test              # 54 个测试：29 个单元 + 22 个调度场景 + 3 个假 agent 端到端
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

测试不消耗真实额度：使用模拟时钟、fixture 额度和重置事件，以及一个假 shell "agent"。22 个场景测试
对应 [docs/TESTING.md](docs/TESTING.md) 里的验收清单。

## 路线图

v0.1.0 已包含：调度器、额度与重置来源、任务队列、worktree 隔离、Codex + SleepyToken 执行器、
后台 daemon、早间报告、本地 dashboard。

后续（尚未包含在此版本）：

- 任务候选自动发现（Codex 历史、Markdown 笔记、GitHub Issues、代码 `TODO`/`FIXME`、Obsidian、
  Apple Reminders），需要用户明确开启；
- 更多执行器：Claude Code、Gemini CLI、OpenCode；
- macOS 菜单栏 app、launchd 安装器、Homebrew tap；
- dashboard 更丰富的额度历史/趋势与重置时间线；
- Windows 验证。

另见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)、[docs/SCHEDULING.md](docs/SCHEDULING.md)、
[docs/PRIVACY_SECURITY.md](docs/PRIVACY_SECURITY.md)、[docs/configuration.md](docs/configuration.md)、
[docs/TESTING.md](docs/TESTING.md)。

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
