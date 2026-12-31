# 业务层全 Rust 重构方案

> 配套阅读：[GitHub Desktop Rust 化：架构分析与渐进迁移方案](./rust-migration-plan.md)、[Electron 功能 → Rust/Tauri 接管清单](./electron-to-rust-shell-map.md)、[Rust 化实施推进计划](./implementation-roadmap.md)
>
> 当前决定：**Tauri-only，不保留 Electron 过渡壳**；**React/TypeScript 可以暂时作为 Tauri WebView 中的 UI 渲染层**，但所有业务逻辑都归 Rust。若连 UI 也要用 Rust，业务核心仍按本文设计，只需把桌面视图换成 Slint/iced 等，另行做 UI 原型。

> **架构修订（2026-12-28）：** 当前桌面 GUI 是原生 Rust/GPUI（见
> [ADR-0002](./adr/0002-gpui-native-desktop.md)），不再使用 Tauri/WebView/React，
> 也不再生成 TypeScript 绑定。本文的业务边界、领域/用例拆分和 Rust 业务层原则仍有效；
> 所有“Tauri command”“React/TypeScript 展示层”“Slint/iced”示例与选型属于历史方案，
> 请按 GPUI 视图和纯 Rust 契约理解。

## 0. 这次范围变了什么

前一版方案把“Rust 核心”主要落实为 Git/账号/存储/平台服务，业务状态仍可能暂留 TypeScript。现在明确收紧为：

> **TypeScript/React 只负责“怎么显示、怎么响应操作”，Rust 负责“现在是什么状态、允许做什么、下一步做什么、结果是什么”。**

这不等于把 `app-store.ts` 和 `dispatcher.ts` 逐方法翻译成 Rust。它们会按业务能力拆成领域模型、应用用例和适配器；旧状态类只作为过渡期的兼容壳。

### 0.1 边界判定

| 放在 Rust（业务层） | 可以留在 TypeScript（展示/交互层） |
| --- | --- |
| 仓库、分支、提交、账号、PR 等领域对象和验证 | 组件树、样式、布局、动画、拖拽反馈 |
| 可提交/可推送/可回滚的判断、错误分类、恢复动作 | 按钮禁用后的视觉样式、确认弹窗文案的本地化 |
| `Dispatcher` 的用例编排、重试策略、并发和锁 | 当前焦点、选中行、展开的 hunk、滚动位置、弹窗开关 |
| Git/GitHub API/数据库/keychain 访问与解析 | 正在输入但尚未保存的文本缓冲区 |
| 持久化草稿、co-author/身份解析、提交信息校验 | 输入框受控值、字符计数展示（规则仍由 Rust 提供） |
| 账号选择、缓存失效、外部变更后的状态重建 | 纯展示性的排序/分组/高亮，前提是不改变产品语义 |
| 操作进度、取消语义、未知写入结果的处理 | 进度条如何绘制、过渡动画 |

原则：**同一个规则只能有一个实现。** 前端可以为了即时反馈防抖调用 `validate_*` 查询，但不能自己维护一套正则或业务判断；业务排序/过滤若影响“用户能看到什么/能做什么”，也放在 Rust。

---

## 1. 从现有代码拆出业务边界

### 1.1 按能力拆分，不按文件拆分

`repo` 是核心聚合，建议按以下限界上下文组织。开始时可放在较少 crate 的模块里，不必每个上下文单独建 crate。

| 上下文 | Rust 负责 | 主要迁移来源 |
| --- | --- | --- |
| `workspace` | 仓库注册表、打开/关闭、别名、本地路径、缺失/移动、worktree 列表、当前仓库选择、仓库级修订号 | `app-store` 的仓库列表/选择部分、`repositories-store`、`repository-state-cache` |
| `git` | status、diff、历史、文件选择暂存、commit/amend、分支/checkout/tag/stash、工作树刷新、Git 读模型 | `lib/git/*`、`git-store`、部分 `app-store` |
| `identity` | 账号、OAuth、token 轮换、endpoint、仓库→账号分配、commit identity、凭据与 askpass 使用 | `accounts-store`、`credential-sessions`、`managed-commit-identity`、`auth` |
| `sync` | clone/fetch/pull/push、进度、非快进/认证失败、取消、远端同步后的刷新 | `git/clone.ts`、`fetch/pull/push`、相关 dispatcher 编排 |
| `operations` | merge/rebase/cherry-pick/revert/squash、冲突状态机、手动解决、continue/abort/undo | `dispatcher` 的多提交操作部分、`rebase`、`multi-commit-operation` 等 |
| `forge` | GitHub REST/GraphQL、仓库元数据、PR、issue、check、通知、缓存/过期/分页/限流 | `api.ts`、各 GitHub/PR/issue/check 缓存 store |
| `preferences` | 持久化设置、编辑器/shell 选择、运行时功能开关读取、迁移 | `app-store` 的偏好部分、`local-storage` |

`Copilot` 相关功能单独列项，第一版不随业务层重构交付；它依赖 TypeScript SDK，硬塞进全 Rust 范围会显著增加风险。旧的统计/遥测也先保行为或暂时降级，不要让它成为迁移的阻塞项。

### 1.2 Dispatcher 是线索，不是接口

当前 Dispatcher 的 300 多个公开方法里混有重复入口、UI 辅助、异步编排和旧兼容逻辑。不要生成 300 个 Tauri commands。先做一张**用例清单**：

| 记录项 | 示例 |
| --- | --- |
| 用户意图 | “把选中的文件提交到当前分支” |
| 输入 | 仓库、当前修订号、文件/行选择、提交信息、amend 标记 |
| 前置状态 | 分支是否 detached、存在冲突操作、有效身份、文件是否仍有变化 |
| 执行步骤 | 校验身份/信息 → 获取仓库写锁 → 重新校验选择 → 暂存 → commit → 刷新 → 发事件 |
| 结果/错误 | 新 OID、状态快照、hooks 拒绝、认证失败、未知结果 |
| 旧入口 | `Dispatcher.commit*` 及所有调用者 |

把相同用户意图合并成一个命令，把分步操作保留为底层能力，不要为了复用而暴露给前端。先穷举用例的负责人是产品行为，不是把 TS 函数签名抄一遍。

---

## 2. Rust 内部的分层

### 2.1 Domain → Application → Adapter

```text
crates/
  domain/
    纯实体、值对象、领域不变量、操作状态机
    不依赖 tokio / SQLite / Tauri / serde / Git 命令
  application/
    用例（commit、push、拉取 PR、切换账号…）
    查询与读模型、工作流、重试/并发策略
    ports：GitEngine、ForgeGateway、RepositoryStore、SecretStore、FileWatcher、Clock…
  contracts/
    命令、事件、错误码、屏幕所需 ViewModel 的 serde DTO
    由 specta/tauri-specta 导出 TS 类型
  infra/
    git_cli.rs / gix.rs / github.rs / sqlite.rs / keyring.rs / platform.rs
    实现 application 的 ports；包含各自的解析和平台细节
apps/
  desktop/      Tauri 壳：窗口、插件、命令薄适配
```

几点约束：

- **Domain 不依赖 Git CLI 输出格式。** `WorkingDirectoryStatus`、`Commit`、`PullRequest`、`Account` 等领域对象不夹带 `--porcelain=2` 原始字段。CLI/JSON 解析留在 `infra`，映射到领域对象。
- **Application 不依赖 Tauri 类型。** 用例可被单元/集成测试直接调用，也可被 Tauri command 调用。Tauri command 只做参数解包、调用用例、序列化结果，保持很薄；不设计 Electron sidecar 通道。
- **不要一个操作一个 trait。** 只在真正的进程/网络/存储/时钟边界定义 port。`GitEngine` 暴露类型化的领域操作，不暴露 `run_git(args: Vec<String>)`；原始 argv 永远不跨越这一层。
- **不要一开始拆二十个 crate。** 先用 `domain`、`application`、`contracts`、`infra` 四个 crate + 应用壳验证边界，出现明确的编译隔离或独立发布需求再拆。
- **不需要 CQRS 框架、事件溯源或消息队列。** 这是单用户桌面应用；用函数、命令枚举、事务和类型化事件即可。CQRS 的“读写分离”只作为一种简化思路：写用例更新真相，读侧生成视图。

### 2.2 Ports 的粒度

建议从这些端口开始，够用即可：

```rust
pub trait GitEngine: Send + Sync {
    async fn status(&self, repo: &RepoLocator) -> Result<RepoStatus, GitError>;
    async fn stage(&self, repo: &RepoLocator, selection: ChangeSelection) -> Result<(), GitError>;
    async fn commit(&self, repo: &RepoLocator, input: CommitInput) -> Result<CommitOutcome, GitError>;
    // merge / rebase / fetch / ... 按类型化操作列出
}

pub trait ForgeGateway: Send + Sync { /* GitHub 操作，不暴露 HTTP 细节 */ }
pub trait RepositoryStore: Send + Sync { /* 注册表、草稿、缓存、偏好 */ }
pub trait SecretStore: Send + Sync { /* token 的读取/写入/删除，值不进日志 */ }
pub trait FileWatcher: Send + Sync { /* 发出“需要刷新”的提示 */ }
```

`GitEngine` 内部再选择 `GitCliEngine` 或 `GixReadEngine`；`application` 不需要知道具体 Git 实现。不要为了“以后可替换”给每个小型辅助函数都包一层 trait，测试只需要替换真正的外部依赖。

---

## 3. 命令、查询和状态模型

### 3.1 用例命令，不是分步 RPC

把一次用户动作做成一个高内聚命令。以提交为例，前端只调用：

```text
CommitChanges {
  repo_id,
  expected_revision,
  message,
  amend,
  selected_changes
}
```

Rust 内部：

1. 从领域/服务取得仓库运行时，校验当前是否允许多提交操作（冲突、进行中的 rebase 等）。
2. 获取仓库写许可；重新读取 Git 状态，校验 `expected_revision` 和文件选择仍然有效。
3. 解析并使用有效提交身份；校验提交消息；应用 `selected_changes` 对应的暂存操作。
4. 调用 GitEngine 提交；读取实际结果（OID、hooks 输出、退出码），刷新读模型。
5. 在事务中保存必要的 UI 元数据，发出带新修订号的事件。
6. 如果结果不确定，返回 `OutcomeUnknown`，刷新实际状态并禁止自动重试；不能盲目回滚或重放。

“暂存文件”“修改提交信息”“提交”可以是独立用户动作，也可以是同一个用户动作的一部分。**由用例定义事务边界，不要让 React 通过三次 RPC 拼出一个业务操作。**

推送、切换分支、解决冲突后的 continue、账号切换同理。前端只传用户意图和选择，不传原始命令参数。

### 3.2 读侧：屏幕 ViewModel

查询返回屏幕可直接渲染的 DTO，不在 React 里做跨领域拼装：

```text
RepositoryView {
  repository_id, revision,
  branch_summary, upstream, ahead_behind,
  working_tree_summary, changes,
  conflict_or_operation_banner,
  allowed_actions,    // 由 Rust 判断，例如 can_commit、can_push、can_continue_rebase
  error_banner
}
```

- `revision` 是每个仓库单调递增的读模型修订号。变更命令传入 `expected_revision`；过期则返回 `StaleState`，UI 刷新后让用户重试，而不是把旧选择作用到新状态上。
- 文件列表、diff、历史等大对象分页/按需加载；不要每次发整个仓库的所有数据。ViewModel 可以依赖查询参数，但业务规则仍只在 Rust。
- UI 收到变更后的 `RepositoryInvalidated`/`RepositoryViewChanged` 事件后查询新视图；允许合并短时间内的失效事件，避免事件风暴。
- `allowed_actions`、错误恢复选项等信息由 Rust 给。UI 只决定如何展示这些选项，不重新推导“是否能提交/是否能推送”。

### 3.3 并发与状态归属

- 每个打开的仓库有一个 `RepositoryActor`（或等价的串行命令队列）。写命令通过 actor 串行化；读查询读取不可变快照或原子替换后的读模型。
- 跨仓库操作由全局调度器按 Git 公共目录、worktree、submodule 的重叠关系取锁；不要只按路径字符串加锁。多锁排序，避免死锁。
- 网络 clone/fetch/push 也属于写操作许可范围；在等待网络期间，UI 仍能读取上一份快照和进度，但冲突操作必须排队或被明确拒绝。
- 长操作由 `OperationRegistry` 管理 `operation_id`、进度和取消。只有纯读取和明确安全的网络操作允许强制取消；已改变索引/工作树的写入不能盲目中止后重放。
- 进程重启后不要把内存中的冲突/操作状态当作真相：从 Git 实际状态重建；本地持久化只存用户数据、草稿、偏好和缓存。

### 3.4 错误与恢复

在 Rust 定义稳定的错误分类（例如 `auth_required`、`non_fast_forward`、`merge_conflict`、`hook_rejected`、`lock_exists`、`stale_state`、`outcome_unknown`）和恢复动作（重新登录、刷新后重试、查看 hook 输出、放弃操作）。UI 负责本地化文案和展示，不根据 stderr 字符串自行判断。

保留脱敏后的 Git stderr 供诊断；错误结构里带 `retryable`/`requires_refresh`/恢复动作，未知错误必须走“刷新状态”路径。

---

## 4. 无 Electron 过渡期：怎么保留旧 React 展示资产

1. **新产品从第一天就是 Tauri。** 旧 Electron 应用只在本地作为行为 oracle、测试录制和展示组件/样式来源；新构建不包含 Electron、Node sidecar、NAPI 桥或“双壳模式”。窗口/菜单/通知/更新等 Electron 主进程职责按 [Tauri 接管清单](./electron-to-rust-shell-map.md) 逐项实现。
2. **只搬纯展示的 React 组件/样式。** 数据来源、事件处理器和 Node 导入要改成生成好的 Tauri command 调用。旧 `Dispatcher` 若暂时保留，只能做“参数映射 + 调用命令 + ViewModel 转旧 props”的 TS 薄层；旧 `AppStore` 只能当展示缓存，不再拥有数据库、API 客户端、Git 调用、校验或规则判断。
3. **按切片把页面接进 Tauri。** 未迁完的页面在开发版可以不完整或先隐藏；在 Tier 0 通过前不发布替换版。不要声称旧 UI 可以原样运行在 Tauri 中，它依赖的 Node 能力必须被删掉。
4. **逐用例切换后立即删除旧 TS 路径。** 不要长期保留两套可写实现；feature flag 只用于开发期灰度，不作为永久分叉。完成一块就收紧边界，例如 `lib/git`、`lib/api`、`accounts-store` 迁走后禁止 UI 再导入。
5. **命令边界从第一天就按 Tauri 设计。** 不再做先 Electron sidecar、后 Tauri 的二次适配；`contracts` 直接生成 Tauri invoke 绑定和传输类型。若要升级 React/状态管理库，那是独立 UI 项目。

不需要先重写全部 React 组件才能开始业务层 Rust 化；纯展示组件先进入 Tauri，数据绑定逐片替换。但“旧 Electron UI 保持不变”不是目标，Tauri WebView 兼容性和去 Node 化都属于迁移工作。

---

## 5. 推荐迁移切片

每个切片必须把对应的查询、命令、持久化、错误处理、事件和 UI 接线一起迁走；不要把“业务逻辑”留在 TS 里等以后。以下切片可以穿插并行，但按风险由低到高：

| 切片 | 覆盖 | 退出条件 |
| --- | --- | --- |
| S0 业务清单与契约 | 盘点 Dispatcher 调用者；定义用例、上下文字段、ViewModel、错误码；建立生成 TS 类型的管线；写 ADR | 每个 Tier 0 流程有唯一用例和 owner；没有用 `Vec<String>`/通用 JSON 作为命令契约 |
| S1 workspace + Git 只读 | 仓库列表/打开/别名/缺失、status、diff、历史、分支列表、ahead/behind、文件监视提示；旧 UI 改为读 Rust 快照 | 新旧只读差分通过；UI 不再调用 Git/DB/fs；旧只读实现删除或仅留作测试 oracle |
| S2 本地写入基础 | 文件/行选择暂存、discard、commit/amend、分支创建/切换/重命名/删除、tag、stash、commit identity 校验 | 写操作不双跑；每次动作后从 Git 读回验证；并发/锁定/未知结果/hooks 用例通过；旧写编排删除 |
| S3 身份与同步 | 账号、OAuth/轮换、多账号 endpoint 与仓库绑定；credential/askpass 接入；clone/fetch/pull/push、进度、非快进/认证失败 | 多账号隔离和 token 轮换通过；代理/证书/SSO 场景通过；凭据不出现在日志；同步进程不再由 TS 启动 |
| S4 高风险 Git 操作 | merge/rebase/cherry-pick/revert/squash/undo、冲突状态与手动解决、continue/abort、worktree、submodule、LFS | 每种 Git 状态可恢复；中止/重启不丢状态；锁与错误处理回归通过 |
| S5 GitHub 产品面 | 仓库元数据、PR/issue/check、通知、缓存过期/分页/限流、刷新与失效 | 账号级缓存隔离；API 错误与降级路径通过；前端无 `fetch` 和 API 客户端 |
| S6 设置、平台与发布收尾 | 偏好、编辑器/shell 集成、功能开关、CLI/deep-link；通知 action、代理/CA；移除旧 stores 与 Electron 依赖；数据迁移/更新器/安装器 | 业务代码只剩 Rust（UI 交互除外）；Electron/Node 业务依赖归零；打包/签名/升级/E2E 通过 |

推荐第一个端到端切片是：**打开仓库 → 查看 status 与 diff → 选文件/行 → 提交**。它同时验证 workspace、Git 读、身份校验、写锁、Git 写、错误、事件和 UI 适配，能尽早暴露状态模型问题。

---

## 6. 测试与约束

- **Domain：** 纯单元测试，覆盖分支/合并状态、名字/路径/选择校验、错误恢复分类，不启动任何进程。
- **Application：** 用 fake `GitEngine`、`ForgeGateway`、`RepositoryStore`、`SecretStore` 测工作流、并发顺序、过期修订号、未知结果和取消；这应是业务测试主体。
- **Adapters：** `GitCliEngine` 在真实临时仓库上做契约/集成测试；`GixReadEngine` 对 CLI 做差分；SQLite 做迁移/事务/账号隔离测试；HTTP 用本地假服务器测分页、限流、重试、TLS/代理配置。
- **ViewModel/合同：** `insta` 快照固定 Rust→TS DTO；生成类型与手写 UI 之间的兼容性由类型检查和契约测试保证。
- **端到端：** 把旧 Electron UI 的测试资产作为行为规范；新流程直接以 Tauri 应用做 WebView2/WKWebView、打包、升级 E2E，旧 Electron 只作为本地 oracle。
- **迁移旧测试：** 当前约 99k 行测试是高价值规范，尤其是 Git 状态、diff、冲突、账号隔离、并发/安全。按行为移植，不要只做表面覆盖率。
- **防止规则回流的 CI 约束：** 前端禁止导入 Node 内建、旧 `lib/git`、`lib/api`、数据库 store；禁止直接网络请求 GitHub；Tauri command 文件限制为薄转发；业务用例不导入 Tauri/SQL/reqwest 具体类型。
- **反模式：** 全局 `Mutex<HugeAppState>`；把旧 4600 行 Dispatcher 变成 4600 行 Rust `match`；为了“以后可扩展”给每个函数加 trait；TS 与 Rust 各写一份校验；每次按键跨 IPC；一条用户动作拆成多次前端 RPC；把所有 UI 文案和纯展示排序搬进 Rust。后面几项是过度迁移，不是目标。

---

## 7. 下一步

1. 先产出 `Dispatcher` 用例清单和第一批 `contracts`（建议从 RepositoryView 与 CommitChanges 开始），同时写 ADR：Tauri-only、不做 Electron 过渡壳、业务层全部 Rust、UI 暂留 TS/React。
2. 建 Tauri 2 应用与 `domain + application + contracts + infra(git_cli)` 最小骨架；用 fake ports 写一个提交用例测试和一个真实临时仓库集成测试。
3. 在 Tauri 内选一个只读视图接入 Rust 快照：只搬纯展示组件/样式，旧 `AppStore` 仅当填充器；新构建不得引入 Electron/Node 业务模块。
4. 跑通“打开仓库 → status/diff → 选文件 → 提交”的端到端切片，再扩展到分支和同步；每个切片删掉旧 TS 路径。
5. 同时按 [Tauri 接管清单](./electron-to-rust-shell-map.md) 完成窗口/菜单/深链/通知/文件对话框/更新器的空壳和验收；业务核心稳定后，再做是否全原生 UI（Slint/iced）的独立原型，不与业务迁移捆绑。
