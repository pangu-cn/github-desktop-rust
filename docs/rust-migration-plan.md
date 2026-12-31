# GitHub Desktop Rust 化：架构分析与渐进迁移方案

> 调研日期：2026-12-28
>
> 源码基线：`desktop/desktop` 的 `development` 分支，提交 [`c946f77`](https://github.com/desktop/desktop/commit/c946f77afcd5a98804cf5ec18c713b106da5f3f7)（2026-12-23）；`app/package.json` 版本为 `4.0.2-beta1`。
>
> 配套排期：[Rust 化实施推进计划](./implementation-roadmap.md)
>
> 本文是架构与迁移建议，不涉及具体业务代码修改。文中的源码行数来自对浅克隆的粗略统计，会随上游更新而变化。

> **架构修订（2026-12-28）：** 当前桌面 GUI 已改为原生 Rust/GPUI，见
> [ADR-0002](./adr/0002-gpui-native-desktop.md)。本文中 Tauri/WebView/React 展示层、
> WebView 兼容性、Tauri 发布链等分析与路线属于 Tauri 时期的历史材料，已被 ADR-0002
> 取代。业务层 Rust、Git CLI 优先、不交付 Electron、先读后写和不自动重放等原则仍然有效。

## 0. 结论

**推荐路线（2026-12-28 修订）：Tauri-only。Electron 不参与交付，也不做 Electron sidecar/NAPI 过渡壳。Tauri 的 Rust 端从第一天承担桌面壳和全业务层；React/TypeScript 只暂时保留在系统 WebView 中作为 UI。Git 首版仍由 CLI 执行写入，不把整个 Git 实现换成 `gix`。**

具体来说：

1. **Git 引擎与编排层分开迁移。** 第一阶段 Rust 仍调用系统/内置的 Git 可执行文件，只接管进程生命周期、参数、环境、锁、错误和进度。这样有真实的 Rust 核心，又不拿 Git 兼容性冒险。
2. **先读后写，先影子后切换。** 只读接口可以同时跑旧实现和新实现并比较结果；写操作绝不能双跑。写路径只允许 feature flag 灰度，结果不明确时刷新仓库状态，不自动重放。
3. **`gix` 用于已证明等价的只读热路径，不用于首版写入。** 截至调研日，`gix` 的开发状态把 push、merge commits、rebase、hooks 等列为未完成；Git CLI 在 hooks、credential/askpass、LFS、SSH、submodules、worktrees 和冲突状态上也是最可靠的兼容性基线。
4. **旧 Electron 只做行为对照，不做过渡壳。** 旧版可以在本地运行、录菜单/快捷键/协议/通知/更新行为，作为验收 oracle；新产品从第一天就是 Tauri。当前渲染进程依赖 Node、`nodeIntegration`、IndexedDB 和 Git，所以旧的 TS 业务代码不能直接搬进 Tauri；但也不为它保留 Electron/Node sidecar。窗口、菜单、单实例、通知、深链、对话框、更新和系统集成逐项改为 Tauri/Rust 实现，见 [Electron 功能 → Rust/Tauri 接管清单](./electron-to-rust-shell-map.md)。
5. **真正的大工程是 TS 状态层，不是 Electron。** `app-store.ts` 约 1.3 万行，`dispatcher.ts` 约 4600 行、有 300 多个公开操作入口。迁移时按限界上下文拆服务，不要机械翻译成更长的 Rust `match`。

**本轮已明确的范围：业务层全部 Rust。** 这里的“保留 React UI”是指保留 React/TypeScript 作为纯展示与交互层，不是继续在 TS 里保留业务逻辑。`AppStore`/`Dispatcher` 承载的用例与状态派生、领域规则、GitHub API、账号认证、持久化、Git 访问和任务调度都归 Rust；具体边界、模块和切片见 [业务层全 Rust 重构方案](./rust-business-layer.md)。Tauri 壳和业务层都从 P1 并行推进，不再有“先保留 Electron 壳、以后切换”的阶段。

如果之后进一步要求**连 UI 也必须是 Rust**，那应在业务核心跑通后单独立项（见第 3 节路线 B），不要和业务层重构、去掉 Electron 同阶段承诺。

---

## 1. 当前架构：哪些能复用，哪些是迁移难点

### 1.1 代码与进程边界

| 层 | 当前实现 | 观察 | 对迁移的含义 |
| --- | --- | --- | --- |
| 桌面壳 | Electron `44.11.2`、Electron Forge `8.0.1` | 主进程约 30 个文件、4300 行；负责窗口、菜单、通知、深链、单实例、Squirrel/ZIP 更新 | 由 Tauri 2 的 Rust 端和平台 crate 重做，按 [接管清单](./electron-to-rust-shell-map.md) 逐项验收 |
| UI | React `16.8.4`、TypeScript、SCSS | `app/src/ui` 约 489 个文件、10.3 万行；CodeMirror 5、xterm 5、react-virtualized | 可先原样保留；Tauri 的系统 WebView 需要单独做兼容性验证 |
| 业务层 | 自定义 `AppStore` + `Dispatcher`，不是 Redux | `app-store.ts` 13244 行；`dispatcher.ts` 4603 行、300+ 公开操作；渲染进程直接做 API/Git/数据库工作 | Rust 化的大头；应拆成 use case 服务，不能逐个函数翻译 |
| Git | `dugite 3.3.4` 启动 Git CLI；`app/src/lib/git` 有 60 个 TS 模块 | 状态用 `git status --porcelain=2 -z`；还包含 diff/rename/binary/LFS/submodule/worktree、hooks 代理、credential/askpass trampoline、仓库写锁 | CLI 是兼容性资产；Rust 先接管编排与安全边界 |
| 数据 | IndexedDB/Dexie；偏好设置放在本地存储；token 用 `keytar`/安全存储适配层 | 账号、仓库、PR/issue/check 缓存、统计等都有各自的 schema 迁移 | 改成 SQLite；缓存可重建，仓库列表/偏好/账号关系需要迁移 |
| GitHub API 与账号 | 渲染进程直接调用 REST/GraphQL；多账号、GitHub Enterprise、按仓库分配账号 | OAuth 凭据有轮换、失效和并发写保护；账号作用域隔离是现有产品语义 | 用 Rust HTTP 服务重做时，账号隔离、撤销、限流必须列入验收，不只是“拿 token 请求 API” |
| 平台与分发 | 官方仅支持 macOS、Windows；Linux 由社区 fork 支持；签名、公证、更新源都是产品身份的一部分 | GitHub Desktop 的 OAuth 应用、更新地址、签名密钥和商标不能当作自有资源 | Rust 版必须是新的应用身份、协议、CLI 名和发布渠道 |

关键证据：

- [`app-window.ts`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/app/src/main-process/app-window.ts#L65-L72) 中 `nodeIntegration: true`、`contextIsolation: false`。
- [`dispatcher.ts`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/app/src/ui/dispatcher/dispatcher.ts)、[`app-store.ts`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/app/src/lib/stores/app-store.ts)。
- [`repository-operation.ts`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/app/src/lib/git/repository-operation.ts) 已包含按仓库/工作树的重叠检测、读写租约、变更保护等并发安全逻辑。这些是应该保留并重写测试的正资产，不能迁移时简化掉。
- [`packaging.md`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/docs/technical/packaging.md) 记录了内置 Git/助手可执行文件、macOS 公证、Squirrel 和现有发布格式。
- [`README.md`](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/README.md#L28) 明确 Linux 不是官方支持平台。

### 1.2 为什么不能“Electron → Tauri”一键替换

Electron 的渲染进程现在相当于一个带完整 Node 权限的本地进程：它能加载 N-API 模块、`fs`、`child_process`、`keytar`，也直接访问 IndexedDB。Tauri 的 WebView 没有 Node，后端默认是 Rust；现有 `lib/` 和 `stores/` 里的大部分代码都不能直接运行。仅替换窗口外壳，等于同时重写它们。

Tauri 也很合适这个产品：系统 WebView 更轻，Rust 后端可直接调用核心库，菜单、通知、更新器、文件对话框、深链和单实例都有官方插件。但 Windows 的 WebView2 与 macOS 的 WKWebView 是不同引擎，现有 React 16/CodeMirror 5/xterm 5 的 CSS、输入法、剪贴板、快捷键和可访问性都必须在两个系统分别回归。既然决定不保留 Electron，WebView 差异就不是退回 Electron 的理由，而是 Tauri 壳必须通过的技术 spike 和平台测试矩阵；另需注意 `webRequest`、拼写建议、通知 action 等 Electron 能力没有一比一替代，见 [接管清单](./electron-to-rust-shell-map.md)。

### 1.3 不应该照搬的部分

- 不要把 `AppStore`/`Dispatcher` 的已有可变状态和事件通知原样翻译成 Rust 全局 `Mutex<State>`。先划清所有权和命令边界。
- 不要复制 Chromium 的 IndexedDB 文件格式。旧数据由旧应用导出的 JSON/SQLite 快照迁移。
- 不要把 GitHub 官方内置的 OAuth client、更新 URL、Squirrel 格式、应用 ID、协议名和 CLI 名继续用于自己的发布版本。
- 不要把 Copilot SDK、AI 冲突解决、PR review 建议等当作第一版范围；它们和 Electron/TS SDK 耦合较深，且不是 Git 核心能力。

---

## 2. “Rust 化”的目标定义

建议把目标写成可验收的句子，而不是“用 Rust 重写 GitHub Desktop”：

> 在 Windows 和 macOS 上，使用同一套 Rust 业务核心完成全部业务规则、状态派生、用例编排、Git/GitHub 访问、账号认证、持久化和任务调度；桌面壳最终使用 Tauri，React/TypeScript 只作为展示与交互层，在功能与键盘操作上与基线等价。所有写 Git 的命令都经过同一个 Rust 调度器；前端不持有进程、文件系统、数据库、网络 API 或凭据访问能力。

第一版非目标：

- 不实现一个新的 Git 引擎；不承诺去掉 Git、Git LFS、OpenSSH 可执行文件。
- 不一次性把 React/TS UI 改成 Rust 原生 UI；但这不代表业务逻辑可以留在 TS。
- 不追求 Copilot 等功能的全量等价；先支持本地 Git 核心流程和基本的 GitHub 账号/仓库功能。
- 不把 Linux 作为首发阻塞项。Tauri 支持 Linux，但上游产品、测试和发布链路都不以它为一等公民；若做，单列平台矩阵。

---

## 3. 路线选择（已定：Tauri-only）

| 路线 | 做法 | 优点 | 主要风险 / 代价 | 决定 |
| --- | --- | --- | --- | --- |
| A. Tauri 2 + React UI + Rust 全业务后端 | Electron 从交付链路移除；Tauri Rust 端负责壳和业务，系统 WebView 只运行 React 展示层 | 满足舍弃 Electron；保留大部分 UI 资产与 Web 开发生态；IPC/权限边界清晰 | WebView 差异；壳的窗口/菜单/通知/更新器/签名需用 Tauri/Rust 重做；整体周期长 | **采用** |
| B. Rust 原生 UI + Rust 全业务后端 | 不用 Tauri WebView；Slint/iced 等直接渲染 UI | 理论上依赖最少、控制最强，可做到“全 Rust” | 重写全部 UI；复杂 diff 编辑、虚拟列表、IME、可访问性、设计系统成本高 | 只有明确要求 UI 也必须全 Rust 时再立项；先做垂直原型 |
| C. Electron sidecar 桥接 | Electron 壳保留，Rust sidecar 逐步接管业务 | 旧 UI 改造最小、便于灰度 | 仍依赖 Electron；增加双壳/协议/打包复杂度；不符合本轮决定 | **已排除，不做过渡壳** |

采用 **A**。旧 Electron 只作为行为 oracle 和 UI/测试资产来源，不是新产品的发布壳。若未来选 B，按“核心 → UI 原型 → 全量迁移”的顺序另立项目，不把 Electron 放回来。

---

## 4. 推荐目标架构

### 4.1 分层

```text
React UI（仅展示与交互；局部选择、滚动、展开、输入缓冲等纯 UI 状态）
       │  typed commands / events （specta / tauri-specta 生成 TS 绑定）
       ▼
apps/desktop：Tauri 2 壳（唯一桌面应用）
  窗口、菜单、快捷键、深链、通知、更新器、文件对话框、系统集成
       │
       ▼
application：Rust 业务层（全部用例、查询、状态与策略）
  workspace / git / identity / sync / operations / forge / preferences
  返回屏幕所需 ViewModel；维护 expected_revision、allowed_actions、错误恢复动作
       │  ports（trait）
       ├── GitEngine：RepositoryCoordinator + Git CLI adapter + gix 只读 adapter
       ├── ForgeGateway：GitHub REST/GraphQL、重试、限流、分页、账号作用域
       ├── RepositoryStore / SecretStore：SQLite、缓存、OS keychain、OAuth/token 轮换
       ├── FileWatcher / Clock：文件事件与时间
       └── Platform：Git credential/askpass、PATH/CLI、注册表等系统集成
```

业务层和适配器都不依赖 Tauri 类型，便于用 fake ports 和独立集成测试验证；产品只通过很薄的 `#[tauri::command]` 暴露用例。**没有 Electron sidecar/NAPI 通道，也不保留“双壳模式”。** 领域层、用例和旧 `AppStore` 元素的对应关系见 [业务层全 Rust 重构方案](./rust-business-layer.md)，Electron 原职责的逐项映射见 [Tauri 接管清单](./electron-to-rust-shell-map.md)。

### 4.2 建议的 Cargo workspace

```text
crates/
  domain/            纯类型、领域不变量和操作状态机；不依赖 UI/DB/Git 命令
  application/       业务用例、查询/ViewModel、ports、并发与错误恢复策略
  contracts/         命令/事件/错误/ViewModel DTO；生成 TS 类型
  infra/             Git CLI/gix、GitHub HTTP、SQLite、keychain、文件监视、平台
apps/
  desktop/           Tauri 2 壳（从第一天就是唯一产品壳）
  cli/               可选：新的命令行入口
```

不要一开始为每个模块建 crate 和 trait。先做 `domain + application + contracts + infra(git_cli)` 和 `apps/desktop`，用假 ports 的用例测试和真实临时仓库的集成测试证明边界，再拆。`infra` 先是一个 crate 内的模块即可；Git 读写协调、CLI/gix 切换也留在适配器内部，不把原始 argv 暴露给业务层或前端。

### 4.3 状态所有权

| 状态 | 所有者 | 说明 |
| --- | --- | --- |
| 仓库列表、别名、缺失标记、账号分配 | Rust / SQLite | 需要迁移；是账号隔离的依据 |
| 分支、HEAD、冲突、rebase/cherry-pick 状态 | Git 本身 | **不写第二份真相**；每次从 Git 状态读取/推导 |
| 输入框当前文本、展开的 hunk、当前选中文件、滚动位置、焦点 | React UI | 高频且易失；不要每次按键跨 IPC |
| 可持久化的提交草稿、co-author/身份解析、提交信息校验、可提交/可推送/恢复动作 | Rust | UI 只做输入缓冲与防抖保存；规则和判定只在 Rust |
| 持久化偏好（主题、编辑器、shell、布局） | Rust / SQLite 或原子写 JSON | 只存非敏感值；token 一律进 keychain |
| GitHub 仓库元数据、PR/issue/check 缓存 | Rust / SQLite，带过期与作用域 | 可按账号/endpoint 清空重建 |
| 长任务（clone/fetch/push） | Rust 任务表 | 有 operation_id、进度事件、取消语义；UI 只是观察者 |

**命令与事件协议**：

- 查询命令返回快照；变更命令返回结果并发出失效/更新事件。
- 进度事件必须带 `operation_id` 并限制缓冲/频率，避免 UI 被大量小事件淹没。
- 长任务支持 `cancel(operation_id)`，但读操作、网络获取和更改 Git 状态的写入要有不同的取消策略。
- 写入结果未知时，UI 刷新状态并显示真实结果；**不要自动再次执行 commit/push/merge**。

---

## 5. Git 层：CLI 作为兼容性执行器，`gix` 逐步做只读优化

### 5.1 分工

| 能力 | 第一版实现 | 后续 |
| --- | --- | --- |
| 仓库发现、refs、revwalk、log、commit 元数据 | Git CLI 起步，建立基线；可并行验证 `gix` | 通过差分测试后切到 `gix` 只读快路径 |
| `status` | 以现有 `--porcelain=2 -z --branch` 的行为为规范，Rust 解析 | `gix::status` 需覆盖 sparse、submodule、ignored、rename、racy git、过滤器等情况后再考虑 |
| diff / patch / 二进制/图片/重命名/行级暂存 | Git CLI | 可先保留现有 diff 数据模型；不要用 `similar`/`imara-diff` 替代 Git 语义的 diff |
| commit、amend、分支、checkout、tag、stash | Git CLI | 之后逐个评测；目前没有理由重写 |
| merge、rebase、cherry-pick、revert、squash、undo、冲突处理 | Git CLI + 明确的状态机 | 这些高度依赖 Git 的 sequencer/merge 状态；首版不要换引擎 |
| clone/fetch/pull/push | Git CLI，解析 `--progress` 的 stderr 流 | 以后再用 `gix` 评估 fetch/clone；push 目前仍明确未完成 |
| hooks、credential helper、askpass、SSH、代理、LFS、submodule、worktree | Git CLI 和现有 helper 机制 | 保留；`gix-rebase`/`gix-sequencer`/`gix-lfs` 等目前不足以替代 |

依据是 `gitoxide` 的开发状态表：[`gix` 功能清单](https://github.com/GitoxideLabs/gitoxide/blob/main/README.md#development-status) 将 push、commit 级 merge、rebase 等列为未完成，同时把 hooks 列为 commit 未覆盖项。`libgit2` 也明确不打算复刻所有 Git 面向用户的命令，且其 Rust 绑定 `git2` 会引入 C 库和与其行为一致性的维护负担（[libgit2 README](https://github.com/libgit2/libgit2#what-it-can-do)）。所以 `git2` 不作为主引擎；`gix` 的未验证写路径也不作为捷径。

### 5.2 必须保留的工程语义

1. **单一写入口。** 任何 `git` 子进程都只能由 `git-core` 启动。渲染进程不直接调用 Node/fs/child_process；Rust 服务不接受前端传来的原始 argv。
2. **锁的键不是简单仓库路径。** worktree、submodule 和共享 Git 公共目录会发生重叠。调度器至少要识别 Git common dir、worktree、submodule 来源路径和真实路径（处理符号链接/大小写）。多资源操作按稳定顺序取锁，避免死锁。现有 `repository-operation.ts` 的行为和测试应作为规范。
3. **Git 状态是唯一真相。** 冲突、rebase、cherry-pick 等状态从 `git rev-parse --git-path`、`git status --porcelain=2 -z` 等读取，不靠手拼 `.git/MERGE_HEAD`（bare、worktree、submodule 的路径布局不同）。
4. **错误类型化。** 用 `thiserror` 建 `GitFailure`：认证失败、非快进、锁文件存在、冲突、hooks 拒绝、网络失败、未知退出码等；保留脱敏后的 stderr 和退出码。UI 不再用字符串匹配判断错误。未知错误必须有明确的“刷新/重试”路径。
5. **流式与有界。** 大 diff、日志、clone/fetch 进度要边读边解析，设置内存上限；发送给 WebView 的数据分页/分块，不能把几百 MB 的 patch 作为一个 JSON 字符串。大二进制文件优先走受控资源 URL，不能 base64 塞进 IPC。
6. **取消语义按操作类型划分。** 只读查询可直接取消；clone 可删除临时目录；fetch/push 要确认是否安全终止；对写索引/提交/merge 的命令，一旦已启动应等待其结果或恢复，不要盲目 `kill` 后自动重试，否则可能留下 `index.lock` 或未知分支状态。
7. **把仓库配置当不可信输入。** 只读自动刷新不要隐式运行 hooks、fsmonitor、过滤器或外部驱动；不要接受 `--upload-pack` 等来自仓库数据的参数，路径参数前加 `--`，敏感命令用显式白名单。认证信息不得出现在 argv、日志、异常文本或崩溃报告里。

### 5.3 路径与解析是高风险细节

- Git 输出的路径本质是字节，不保证 UTF-8。Rust 侧用 `bstr`/`OsString` 处理；不要一开始就强制转成 `String`。Windows 的长路径、UNC、盘符大小写、macOS 的 Unicode 规范化都需要单独测试。
- 参数必须结构化构造。保留 `--no-optional-locks`、`--porcelain=2 -z`、`--` 分隔符、编码/颜色相关开关等现有保护；不要用 shell 拼接。
- 保留 `GIT_DIR`/`GIT_WORK_TREE`/`GIT_*` 继承与清理规则、hooks 环境、askpass/credential trampoline 的账号作用域。否则用户自己配置的 git 行为会悄悄变化。
- `.gitattributes` 的 filters、line endings、binary/text 判定、textconv、symlink、submodule、LFS pointer、图片类型等，都会影响 diff 展示。它们是 CLI 的强项，也是纯库实现最容易不一致的地方。

### 5.4 文件监视与性能

`notify` 适合作为“仓库可能变了”的提示，不应作为正确性的唯一来源。实现建议：只监视工作树、`HEAD`/index/refs 等必要路径；去抖并合并事件；网络盘/监视器溢出时回退到窗口聚焦或周期刷新；点击刷新和提交后显式刷新。不要把监视事件直接当成可安全使用的 diff。

性能目标应以当前版本为基线单独测量，例如：首次显示仓库状态的 p95、连续切换仓库、10 万文件仓库、超长 diff、冷启动时间和内存。`gix` 只有在差分测试通过且测得收益时才启用；“用 Rust 重写”本身不等于更快。

---

## 6. Rust 依赖选型

下表的版本是 2026-12-28 查询 crates.io 的最新稳定版，仅用于选型起点。`gix` 仍是 `0.x`，API 会有破坏性变化，应精确锁定版本并封装在自己的 adapter 后面；上线前用 `cargo-deny` / `cargo-about` 做许可证和供应链检查。

| 用途 | 建议依赖 | 说明 |
| --- | --- | --- |
| 桌面壳 / IPC | `tauri` 2.13.x；官方插件 `dialog`、`notification`、`updater`、`single-instance`、`window-state`、`deep-link`、`opener`、`clipboard-manager` | 需要文件对话框、系统通知、升级和深链；不要给前端开放通用 shell/fs 权限，平台操作留在后端 |
| Git 只读 | `gix` 0.91.x | 纯 Rust，用于 discovery/refs/revwalk/status 等候选；按操作灰度，保留 CLI 回退 |
| Git 的 C 绑定备选 | `git2` 0.22.x | 仅在 `gix` 明确缺能力且收益足够时局部采用；libgit2 为 GPLv2 + linking exception，引入前确认合规和跨平台 TLS/SSH 构建 |
| 异步、取消、通道 | `tokio` 1.55.x、`tokio-util` 0.7.x | 长任务、进程/网络、progress 事件、取消；CPU/Git 阻塞工作用 `spawn_blocking` |
| 序列化 / 类型生成 | `serde`、`serde_json`；`specta` / `tauri-specta` | Rust DTO 生成 TS 类型和 Tauri invoke 绑定；同一批契约也用于单元测试和旧 oracle 对比 |
| GitHub REST / HTTP | `reqwest` 0.13.x；REST 可用 `octocrab` 0.55.x | GraphQL/流式/自定义 ETag 和分页仍可能需要薄封装；若采用 `octocrab`，不要让它掩盖产品层重试/限流语义 |
| 本地数据库 | `rusqlite` 0.44.x + `rusqlite_migration` 2.9.x；或 `sqlx` 0.9.x | 建议 SQLite 分持久表和可重建缓存；`rusqlite` 简单、离线编译友好，放在阻塞线程里执行。不要在 UI 侧暴露通用 SQL |
| OS 凭据 | `keyring` 4.2.x、`secrecy` 0.10.x、`zeroize` 1.9.x | Windows Credential Manager / macOS Keychain；token 不进 SQLite、日志或 IPC；验证多账号与旧 `keytar` 条目的迁移 |
| 文件事件 | `notify` 9.0.x | 仅做失效提示和去抖；保留聚焦/手动刷新回退 |
| 日志与错误 | `tracing`、`tracing-subscriber`、`thiserror` 2.0.x | 结构化字段：operation、repo_id、duration、exit_code；路径和认证信息要按环境脱敏；`anyhow` 只用于应用边界 |
| 富文本 / Markdown | `comrak` 1.5.x + `ammonia` 4.2.x | 若仍用 WebView 的 `marked` + DOMPurify，也可直接复用前端方案；不要两套同时渲染未净化 HTML |
| 图片 | `image` 0.25.x、`ddsfile` 0.6.x | 统一做尺寸/内存限制和缩略图；预览数据与原始 blob 分离 |
| 终端 | `portable-pty` 0.9.x + 前端 `xterm.js` | 用户终端才需要 PTY；Git 内部操作优先管道和结构化进度，不使用伪终端 |
| 语法高亮 | 保留前端 CodeMirror；原生 UI 才考虑 `syntect` 5.3.x / `two-face` | 现有 `app/src/highlighter` 已是 DOM-free worker，直接重写收益有限 |
| 非 Git 文本 diff | `similar` 3.3.x 或 `imara-diff` 0.2.x | 用于应用内的普通文本比较/预览；**不**用来冒充 Git 的 diff 语义 |
| 操作系统 API | `windows` 0.101.x + 各平台 `cfg` 模块 | PATH/注册表、任务栏、CLI trampoline 等平台细节；优先用 Tauri 插件，缺的才自己封装 |
| 路径/字节 | `bstr` 1.14.x；`std::path` | Git 字节路径和 Windows Unicode 路径不能假设 UTF-8 |
| 测试 | `cargo-nextest`、`insta` 1.49.x、`proptest` 1.12.x、`tempfile` 3.27.x、`criterion` 0.8.x | 差分快照、解析器属性测试、真实仓库 fixture、性能回归 |

编译/发布工具：`cargo-deny`、`cargo-about`、`cargo-vet`（可选）；CI 用 Tauri 的 Windows/macOS bundler 或平台原生工具。Tauri 的官方更新器、NSIS/MSI 与 macOS `.app`/DMG 都要重新建立签名和更新通道；不要复用上游已有的签名密钥、更新清单或 Squirrel 端点。

### 6.1 原生 UI 的框架备选（仅路线 B）

如果要求 UI 也用 Rust，建议先以同一个“仓库列表 + 变更列表 + diff + 提交”垂直切片做 2 周原型，再决定：

| 框架 | 倾向 | 必验项 |
| --- | --- | --- |
| Slint 1.19.x | 声明式、Rust 驱动，适合产品化表单/侧栏，先做的首选候选 | 大文本 diff 的虚拟化、文本选择、IME、可访问性、Windows/macOS 打包 |
| iced 0.14.x | 全 Rust、Elm 式状态管理，自定义绘制灵活 | 富文本/代码编辑器要大量自研；可访问性和 IME 需验证 |
| Dioxus 0.7.x | 类 React 的 Rust 组件体验，团队若有前端背景较易上手 | 确认目标平台的渲染方式、性能、可访问性和桌面成熟度 |
| egui 0.38.x | 最快做内部工具和原型 | 对需要精细排版、可访问性和原生观感的消费级 Git 客户端，需谨慎评估 |
| gpui 0.3.x | GPU 渲染、Zed 背景，性能探索价值高 | 仍是 0.x、API 变动较快；团队要有相应投入 |

不要先用 Tauri 迁移到一半再顺手换 Slint/iced；这两类变更的回归面会叠加。

---

## 7. 分阶段迁移计划与门槛

以下人月是**粗略量级**，假设 2–3 名全职工程师、Windows+macOS 真机/CI、Tauri-only（不保留 Electron）、业务层全部 Rust、以完整产品等价为目标，不包含 Copilot 类功能和原生 UI 重写。若只有 1 人，应先缩小范围并延长时间线；不要按日历承诺。每个阶段应交付可用切片，而不是最后一次性集成。

| 阶段 | 工作 | 交付/验收门槛 | 粗估人月 |
| --- | --- | --- | ---: |
| P0 基线与治理 | 固定上游提交；列 Tier 0 流程；记录旧 Electron 的菜单/快捷键/协议/通知/更新行为作为 oracle；建真实仓库 fixture；确认许可证/商标/新 app 身份；写 ADR | 每项 Tier 0 有 owner、对照行为和测试数据；Tauri 身份、协议和前期待验收项确定；能并排安装旧版与新原型 | 1–2 |
| P1 Tauri 基础壳 + Rust 骨架 | 从第一天建 Tauri 2 应用（窗口、菜单、IPC、capabilities/CSP、日志、文件对话框）；domain/application/contracts/infra(git_cli)；盘点 Dispatcher 并定首批用例/ViewModel/错误码；搬入纯展示 React 组件 | 新构建不含 Electron/Node 业务依赖；首批契约生成 TS 类型；窗口/菜单/对话框基础 smoke 通过；用例用 fake ports 测试 | 4–7 |
| P2 只读业务切片 | Tauri 内完成仓库注册/打开、status、diff、历史、分支列表、ahead/behind 和读模型修订号；只读结果与旧 oracle 对照；并行做 `gix` 差分原型 | Windows/macOS 对照结果为零（归一化后）；性能不劣于基线；该切片不依赖 Electron/Node/TS 数据库；UI 只读 Rust 快照 | 4–8 |
| P3 本地写入基础 + 身份/同步 | Rust 负责暂存/行级暂存、discard、commit/amend、分支/checkout/tag/stash；账号/OAuth、token 轮换、仓库账号绑定、credential/askpass；clone/fetch/pull/push、进度与取消 | 写操作不双跑且能读回验证；未知结果/锁/hooks/非快进/多账号失败路径通过；旧写编排与 TS Git 启动路径删除 | 10–16 |
| P4 高风险操作 + GitHub 产品面 | Rust 接管 merge/rebase/cherry-pick/revert/squash/undo/冲突/worktree/submodule/LFS；GitHub REST/GraphQL、仓库元数据、PR/issue/check、通知、缓存失效 | 每种 Git 操作可恢复；账号级缓存隔离；限流/分页/错误降级通过；前端无 API 客户端和 `fetch`；业务用例测试覆盖过期修订号与并发 | 8–14 |
| P5 Tauri 发布能力与收尾 | 设置/编辑器/CLI/深链；通知 action、代理/CA、登录与系统集成；安装器、CLI PATH、自动更新、回滚、旧数据迁移；删完旧 TS 业务与 Electron 依赖 | 业务代码只剩 Rust（纯 UI 除外）；Electron/Node 业务依赖归零；两平台安装、签名/公证、更新、深链、单实例、卸载升级通过；E2E 全绿 | 6–12 |
| P6 可选：原生 UI | Slint/iced 等重写 UI；或只把部分高负载视图（diff/历史）原生化 | 可访问性、IME、键盘全流程、像素/布局回归通过 | 12–24（另计） |

基准路线合计约 **33–59 人月**；按 2–3 人团队和范围差异，大致需要 **11–30 个月**，这是完整替换成熟产品的量级。**P2–P3 的可用切片可以更早独立交付；不要把完整 Tauri 上线当作第一次可用版本，也不要把业务层迁完留到最后。**

详细用例、领域边界、状态模型和逐切片退出条件见 [业务层全 Rust 重构方案](./rust-business-layer.md)。

### 7.1 前 8 周的可执行切片

1. **第 1 周：** 冻结上游基线；写 ADR（Tauri-only、不做 Electron 过渡壳、业务层全部 Rust、UI 暂留 TS/React、Copilot 等非范围）；录制旧 Electron 的窗口/菜单/快捷键/协议/通知/更新行为；开始 Dispatcher 用例清单；确认商标与 OAuth 方案；建 Windows+macOS CI。
2. **第 2–3 周：** 建 Tauri 2 应用和 capabilities/CSP；定义首批 `contracts`（RepositoryView、Status/Diff、CommitChanges）与 ports；实现 Rust `domain`/`application` 骨架和调用 Git CLI 的仓库发现/`status`；把纯展示 React 组件/样式放进 Tauri WebView；新构建不引入 Electron。
3. **第 3–4 周：** 接通 Tauri 内的“打开仓库/status/diff”只读视图；用旧 oracle 录制的输出做对照（只读 shadow，不在新产品里运行旧 TS 实现）；测试非 UTF-8 路径、worktree、submodule、CRLF、过滤器、未跟踪、忽略和大仓库；同时做 `gix` 只读 benchmark。
4. **第 5–6 周：** 实现 Rust `RepositoryCoordinator` 路径重叠/排序加锁测试与 `CommitChanges` 完整用例（fake ports + 真实临时仓库）；故障注入（并发写、退出码、超时、取消、截断输出、磁盘满/权限拒绝）；Tauri 菜单、单实例、深链、文件对话框 smoke；前端不做“先暂存再提交”的两段 RPC。
5. **第 7–8 周：** 在 Tauri 接通“打开仓库 → status/diff → 选文件 → 提交”的端到端切片，删掉该切片旧 TS 写路径；验证当前 React 资源在 WebView2/WKWebView 的输入、滚动、拖放和可访问性；做通知/更新器/签名的空壳 spike；召开 go/no-go，通过后才扩展到更多用例。

第一周的产出不应该是一堆 crate；应该是一份可执行的等价矩阵、一个真实仓库语料集和一个能跑通 status 的最小端到端调用。

---

## 8. 数据、账号、安装与更新迁移

### 8.1 旧数据

- **仓库注册表、别名、账号分配和偏好**：优先由旧 Electron 应用提供“导出 JSON/SQLite 快照”的迁移命令。不要从渲染进程直接读 IndexedDB LevelDB 文件。
- **PR/issue/check/通知等缓存**：不需要精确迁移，重建即可；新版本首次启动后后台刷新并显示加载态。
- **token**：不要把 token 导出成明文文件。若旧版安全存储条目可兼容读取，可在用户同意后按账号/endpoint 导入并刷新；否则让用户重新登录。旧 `keytar` 服务名、账户键、轮换字段格式需要单独 spike，不可假设跨平台可读。
- **迁移安全**：导入前校验 schema/版本；失败时备份并继续以空数据启动；绝不因迁移失败删除旧数据。旧版与新版本应可并排安装和并存（独立 bundle ID、userData 目录、协议、CLI 名称、安装器身份）。

### 8.2 账号与 OAuth

- 新应用使用自己的 GitHub OAuth 应用或 GitHub App 配置，并把 client ID 等公开标识与发布身份隔离；不要复用 GitHub Desktop 内置的 OAuth client secret（上游文档已明确那是测试/官方用途）。
- 保留现有产品的账号语义：多个账号可以属于同一 endpoint；仓库明确绑定账号；后台 Git 凭据请求只使用该仓库绑定的 endpoint/账号；不能用“找一个已登录账号”替代。实现上把 refresh token 轮换与每个账号的并发保护做成服务，UI 只拿账号摘要。
- 尽量使用系统浏览器完成授权和重新认证，避免在 Rust 主进程里重复实现全部浏览器行为；回调协议要防重放、校验 state，且新协议名不能抢占官方应用的协议。
- Git 侧仍可走 Git CLI 的 credential helper/askpass trampoline；这是兼容 SSH、HTTPS 重定向、credential helper 的好边界。不要把 token 放进远程 URL。

### 8.3 代理、TLS 与网络

这是 Tauri 迁移最容易被低估的项。Electron 的网络栈/系统代理行为不等于 Rust `reqwest`，Git CLI 又有自己的代理配置。要单独验证：

- 系统代理、手工 `HTTP(S)_PROXY`、PAC/自动代理、带认证的代理；Windows 和 macOS 的系统 API 路径不同。
- 企业自签 CA、客户端证书、证书吊销、代理 MITM；选择 `reqwest` 的 TLS 后端前确认其是否使用 OS 信任库以及能否导入 Git/系统 CA 设置。
- Git CLI、GitHub API、WebView 加载可能走不同路径；不要假设只配置其中一个就够了。
- 限流、ETag/If-None-Match、分页、条件请求、token 刷新失败、401/403/404 的不同语义、GitHub Enterprise endpoint 的登录流程都要列验收。

### 8.4 打包、更新、许可证

- 新的 bundle ID/App ID/产品名，协议/文件关联/CLI 名；签名证书、macOS notarization、Windows Authenticode 都由自己持有。Tauri updater 的签名验证与 OS 代码签名是两件事。
- 可执行文件/安装器、权限提升、卸载、更新后恢复、旧版本卸载迁移、Squirrel/现有更新器切换和崩溃回滚都要做。
- GitHub Desktop 代码是 MIT，但 GitHub 名称/logo 等商标不在 MIT 授权内；公开 fork 应改名、换图标，保留 MIT 版权声明，并核对拟移植代码的归属。
- Git、Git LFS、OpenSSH 等外部可执行文件有各自许可证。例如 Git 为 GPLv2，独立进程捆绑和分发时通常仍需履行相应源码提供义务；libgit2 是 GPLv2 + linking exception。是否采用某库/如何捆绑，应让合规负责人确认，不要只按“Rust crate 的 MIT/Apache 标签”判断。

---

## 9. 测试与验收策略

### 9.1 差分测试与影子模式

- **只读**：在开发/测试环境用旧 TS+dugite 作为 oracle，与新 Tauri/Rust 实现同时或离线执行，归一化领域对象后比较：仓库存在性、branch/upstream/ahead-behind、文件状态及排序、rename/旧路径、冲突计数、diff 的 hunk/行类型/二进制标记、错误分类。差异写本地诊断日志，脱敏；旧实现不进入新构建。
- **写入**：不双跑。按操作类型、平台、仓库规模和账号类型灰度；每一步后从 Git/文件系统读回验证不变量（HEAD、refs、index、工作树状态、无遗留操作状态）。
- **业务用例**：用 fake `GitEngine`/`ForgeGateway`/存储测试工作流、状态机、并发顺序、过期修订号、未知结果和取消；不要只靠真实仓库 E2E 才能跑用例测试。
- 不要比较带时间戳、绝对路径、进度百分比的原始文本；定义稳定的归一化/快照格式。
- 写操作出现未知退出时，只做状态恢复和信息刷新，绝不把同一请求自动送旧实现重试。

### 9.2 语料与故障注入

至少覆盖：大仓库、很多未跟踪文件、忽略文件、部分暂存、行级暂存、重命名/复制、二进制/图片、CRLF/LF、无末尾换行、symlink、submodule、nested repo、bare、linked worktree、shallow、分支/标签冲突、detached HEAD、rebase interactive 中状态、cherry-pick/revert/squash 冲突、LFS、hooks 输出与拒绝、credential helper 重定向、GitHub Enterprise、多账号同 endpoint、非 ASCII/非 UTF-8 路径、Windows 长路径和大小写、只读目录/磁盘满/权限拒绝、断网和限流。

解析器用 `proptest` 做属性测试，领域对象用 `insta` 快照；对 `status`/diff/错误解析器做模糊测试。为长任务准备可控的慢速假服务器和取消/超时测试。

### 9.3 质量门槛

- Tier 0 流程 Windows 与 macOS 均通过，键盘全流程可完成；Windows WebView2/macOS WKWebView 的视觉和输入兼容性有截图/录屏对比。
- 前端不包含业务规则：不直接访问 Git/数据库/GitHub API/凭据，不复制校验、重试或“是否允许操作”的判断；用依赖边界检查防止旧 store/API 入口回流。
- 无新增的 Git 锁残留；并发读/写和跨 worktree 操作有回归测试；应用崩溃/强制退出后能从 Git 实际状态恢复。
- 日志/崩溃报告中查不到 token、auth header、凭据 helper 输出；IPC 没有“执行任意命令/读取任意文件”的接口。
- 冷启动、首次状态时间、大 repo/diff 的 p50 与 p95 先测基线；改造后不得无故退化，`gix` 切换必须有可复现收益。

---

## 10. 主要风险与决策点

| 风险 | 信号 | 应对 |
| --- | --- | --- |
| 上游持续演进，移植永远追不上 | 基线冻结后很快出现大量新提交 | P0 固定 `c946f77` 的等价矩阵；迁移期只 cherry-pick 安全修复；先交付垂直切片，不承诺跟随每个上游版本 |
| TS 巨类拆成 Rust 后仍不可维护 | 出现全局大 `Mutex<State>`、命令函数几百行、UI 仍需大量业务判断 | 用领域/用例划分服务；把临时 UI 状态留在前端；设计评审以“一个写操作从命令到 Git 状态的路径”为准 |
| 业务层名义 Rust、实际是碎片化 RPC | 一个用户动作需前端多次调用；前端重新拼状态、重试或补救；同一校验在两边出现 | 一个用户意图一个高内聚用例；用 `expected_revision`/`allowed_actions`/错误恢复动作把判断留在 Rust；端口和用例评审 |
| `gix` API/行为漂移或缺少边界语义 | 差分测试出现路径、filter、submodule、sparse、锁等差异 | 精确 pin 版本，adapter 隔离，逐操作 feature flag；不通过对 `gix` 的“大致相似”放松验收 |
| WebView 差异导致 UI/输入回归 | 菜单、拖放、剪贴板、输入法、快捷键、字体/滚动不一致 | P1 就做真实 UI 组件的 Tauri 技术 spike；按 WebView2/WKWebView 分别跑 E2E/人工矩阵；针对差异定制 Rust/UI 实现，不把 Electron 放回交付链路 |
| Rust 网络栈不继承系统代理/CA | 企业环境 API 可用但 Git 不可用，或反之 | 单独列网络里程碑；用 OS 代理/证书 API 或明确支持的库；做企业环境验收 |
| 账号/凭据迁移造成数据或安全问题 | 多账号错绑、token 进日志、旧数据丢失 | 复用/移植现有安全模型和测试；先 exporter + dry-run；token 不落地；灰度 + 用户可见回退 |
| 更新/签名路径没打通导致无法发布 | 开发版可运行，安装/更新/卸载失败 | 把 P4 的打包/更新/卸载当作功能开发；早期做签名/更新的空壳 spike |
| “全 Rust”目标膨胀成原生 UI 重写 | 核心尚未等价就启动 UI 框架迁移 | 核心→Tauri+React→原生 UI 三道闸；原生 UI 单独原型和预算 |
| 法律/品牌问题 | 复用官方 OAuth、图标/名称、更新源 | 新身份从 P0 就确定；复用 MIT 代码保留声明；许可证清单与合规评审 |

**范围决定（2026-12-28）：** Tauri-only，不保留 Electron 过渡壳；业务层全部 Rust；React/TypeScript 暂时保留为纯 UI 层。若之后调整为连 UI 也全部 Rust，则按路线 B 对 Slint/iced 做原型并重新定周期/范围；不要把它当作当前承诺的一部分。

---

## 11. 建议的立即行动

1. 写 ADR：业务层全部 Rust、UI 暂留 TS/React、目标平台、是否保留 Git CLI/内置 Git、Copilot 等非范围、新的应用身份和 OAuth 方案。
2. 产出 Dispatcher 用例清单：按“用户意图—前置状态—执行步骤—结果/错误—旧入口”记录，合并重复入口；建立 Tier 0 等价矩阵，把现有 `app/test` 中 Git 状态/diff/冲突/账号/并发相关的测试标为高价值移植对象。
3. 先定义 3–5 个命令级契约（RepositoryView、Status/Diff、CommitChanges 等）和 ports，建最小 Tauri 应用与 Rust workspace；接通一个只读仓库视图，并用 fake ports 测一个完整提交用例；同时做 `gix::status` 与 Git CLI 的差分实验。
4. 把“仓库/账号/凭据”和“仓库操作调度”作为两个独立安全模块设计并评审；旧 TS 层只做 UI 映射，不保留第二份业务规则。
5. 在进入写迁移前做一次 Tauri 空壳 spike（窗口、菜单、IPC、keychain、WebView 资源、安装/升级），结果写入 go/no-go 记录；同时在第一批用例完成后开始删对应 TS 实现。

---

## 参考

- [GitHub Desktop 源码基线 c946f77](https://github.com/desktop/desktop/commit/c946f77afcd5a98804cf5ec18c713b106da5f3f7)
- [Rust 化实施推进计划](./implementation-roadmap.md)（本文配套文档）
- [业务层全 Rust 重构方案](./rust-business-layer.md)（本文配套文档）
- [Electron 功能 → Rust/Tauri 接管清单](./electron-to-rust-shell-map.md)（本文配套文档）
- [GitHub Desktop README（MIT、平台、社区 Linux fork）](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/README.md)
- [Electron 窗口安全设置 app-window.ts](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/app/src/main-process/app-window.ts#L65-L72)
- [现有打包流程](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/docs/technical/packaging.md)
- [OAuth 与多账号说明](https://github.com/desktop/desktop/blob/c946f77afcd5a98804cf5ec18c713b106da5f3f7/docs/technical/oauth.md)
- [gitoxide 功能状态与限制](https://github.com/GitoxideLabs/gitoxide/blob/main/README.md#development-status)
- [libgit2 README（能力、许可证）](https://github.com/libgit2/libgit2/blob/main/README.md)
- [Tauri README（系统 WebView、平台、打包和更新）](https://github.com/tauri-apps/tauri/blob/dev/README.md)
- crates.io 查询于 2026-12-28：`tauri` 2.13.1、`gix` 0.91.0、`git2` 0.22.0、`tokio` 1.55.1、`keyring` 4.2.0、`reqwest` 0.13.5、`rusqlite` 0.44.0、`notify` 9.0.1 等。
