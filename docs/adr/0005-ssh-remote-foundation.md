# ADR-0005：SSH 远端同步基础切片与安全边界

- 状态：Accepted（2027-01-02 已合入 main）
- 日期：2027-01-02
- 范围：`crates/*` 与本文档；不改 `apps/desktop`，不实现 UI、OAuth 或 GitHub App

## 背景

截至 2027-01-01，应用只有本地 Git 操作：`crates/application` 的 `GitEngine`
port 与 `RepositoryService`，`crates/infra` 的 `GitCliEngine`（系统 Git CLI）及
解析器。没有 fetch/pull/push/clone，也没有任何远端命令。

`docs/implementation-progress.md` 的“认证与提交签名计划”规定：系统浏览器 OAuth
暂缓（GitHub App 未注册）；SSH 认证与密钥生成不依赖 OAuth，可独立推进；提交签名
可选；凭据不得进入 argv、URL、日志或 SQLite；认证失败不得自动重放；不得通过关闭
host key 校验或自行实现 SSH 协议来简化。

本切片交付一个无 UI、可合并的远端 Git 基础层，以及 SSH 的产品/安全边界，便于后续
UI 切片和凭证管理切片在不改业务契约的情况下接入。真实 SSH/GitHub 远端不在本次
验证范围内（见“已验证 / 未验证”）。

## 决策

### 1. 模型、端口与用例

- **domain**（新 `crates/domain/src/remote.rs`）：
  - `RemoteOperation { Fetch, Pull, Push }`。
  - `RemoteFailureKind { Authentication, Rejected, Unreachable, Other }`，带稳定的
    `code()`。
  - `RemoteSyncOutcome { operation, remote: Option<String>, branch: Option<String>,
    updated, summary }`。`remote == None` 只表示“使用当前分支配置的 upstream”。
  - `RemoteProgressPhase`、`RemoteProgress { operation, phase, processed_objects,
    total_objects }`：为后续流式进度预留的词汇（本切片不产生中间进度，见第 5 节）。
  - 纯函数参数守卫：`remote_embeds_url_credentials`、`is_safe_remote_argument`、
    `is_safe_remote_branch_argument`，application 与 adapter 共用。
- **contracts**：新增 serde camelCase 视图 `RemoteOperationView`、
  `RemoteFailureKindView`、`RemoteFailureView`、`RemoteProgressPhaseView`、
  `RemoteProgressView`、`RemoteSyncOutcomeView`、
  `RemoteSyncResultView { outcome, repository }`。结果内嵌新的 `RepositoryView`
  快照与新 revision，形状与 `CommitResultView` 一致。错误视图只含
  operation/kind/exitCode/脱敏 message，不含任何 Rust 错误内部或凭据。
- **application**：
  - 新 `RemoteSyncError { operation, kind, exit_code, message }`；`message` 是
    Git stderr（或短适配器说明），有界（8,000 字符）并已脱敏。`AppError::Remote`
    通过 `#[from]` 接入；`code()` 依次为
    `remote_authentication_failed`、`remote_rejected`、`remote_unreachable`、
    `remote_command_failed`；`recovery()` 给出用户下一步提示；
    `RemoteSyncError::to_view()` 提供结构化视图。本地 `GitError` 不变。
  - `GitEngine` **新增带默认实现的 port 方法**，避免破坏已有实现：
    - `fetch(root, remote: &str, branch: Option<&str>)` → `git fetch <remote>
      [<branch>]`。
    - `pull(root, remote: Option<&str>, branch: Option<&str>)` →
      `git pull --ff-only [<remote> <branch>]`。
    - `push(root, remote: Option<&str>, branch: Option<&str>)` →
      `git push [<remote> <branch>]`，绝不 force/delete，也不设置 upstream。
    默认实现返回 `RemoteFailureKind::Other` 的“不支持”错误。选择默认方法而不是
    新 trait，是因为 `apps/desktop` 现有的
    `RepositoryService::new(Arc::new(GitCliEngine::default()))` 无需任何改动就能获得
    远端用例；现有本地 fake engine 也不必扩写。若后续需要独立替换远端实现，可再从
    `GitEngine` 拆出 `RemoteSyncEngine` trait，不影响现有调用方。
  - `RepositoryService` 新增：
    - `fetch_remote(repository_id, expected_revision, remote, branch: Option<&str>)`：
      remote 必填；branch 可选。
    - `pull_branch(repository_id, expected_revision, remote: Option<&str>,
      branch: Option<&str>)` 与
      `push_branch(...)`：`(Some(remote), Some(branch))` 是显式目标；
      `(None, None)` 使用当前分支配置的 upstream；只给一半在本地即以
      `invalid_input` 拒绝。pull 的 branch 是远端分支，push 的 branch 是本地分支
      （推到远端同名分支）。
    - 三个用例都走现有 `lock_and_validate`：协调器写锁、expected revision、
      重新读取 status 并检测漂移，再调用 adapter 一次。成功后 `publish_snapshot`
      返回带新 revision 的 `RemoteSyncResultView`。失败返回 `AppError::Remote`，
      不重放，也不伪造成功结果；调用方按现有写失败约定刷新真实仓库。
    - `pull_branch` 在 unborn、detached HEAD、或已有 paused
      merge/rebase/cherry-pick/revert 时于 Git 之前拒绝；`push_branch` 在 paused
      operation 时拒绝，显式 branch 必须是现存本地分支，upstream 模式要求非
      unborn/detached；`fetch_remote` 只读 refs，可在 paused operation 时运行。
    - **pull 策略：仅 fast-forward。** 分叉分支失败为 `Rejected`，不会自动 merge、
      rebase 或产生冲突/合并提交。是否提供 GitHub Desktop 式 merge/rebase pull 是
      后续独立的 UI/产品决策，不在本切片静默扩大。
- **adapter**：`GitCliEngine`（`crates/infra/src/git_cli.rs`）实现三个方法；分类和
  脱敏的纯函数在新 `crates/infra/src/remote_cli.rs`。

### 2. 结构化错误分类

分类在 adapter 中完成，基于 `LC_ALL=C` 下 Git 的英文 stderr，优先级为
**Authentication → Rejected → Unreachable → Other**：

| kind | code | 典型 Git 文本（节选） |
| --- | --- | --- |
| Authentication | `remote_authentication_failed` | `Authentication failed`、`could not read Username`、`terminal prompts disabled`、`Permission denied (publickey`、`Permission to … denied`、`Invalid username or password`、HTTP 401/403、`Host key verification failed`、`remote: Repository not found` |
| Rejected | `remote_rejected` | `[rejected]` + `non-fast-forward`/`fetch first`、`[remote rejected]`（hook/策略）、`failed to push some refs`、`Updates were rejected because`、`Not possible to fast-forward, aborting.`、`Diverging branches can't be fast-forwarded` |
| Unreachable | `remote_unreachable` | `Could not resolve host(name)`、`Connection refused/timed out`、`Network is unreachable`、`No route to host`、`Failed to connect`、`unable to access`、`does not appear to be a git repository`、`Could not read from remote repository`、远端提前断开、TLS 握手失败、HTTP 5xx |
| Other | `remote_command_failed` | 其余，包括 `has no upstream branch`、`There is no tracking information for the current branch.`、坏配置、adapter 不支持、spawn 失败、非法参数 |

- 原始 stderr 文本总是随 `message` 返回（脱敏、裁剪到 8,000 字符），所以启发式
  分类误判时用户仍能看到 Git 的真实说明。application/UI 不再解析 stderr。
- 无 upstream 不是认证或拒绝：保留为 `Other`，只是“其它 Git 失败”的一种；应用层
  不自行猜测 upstream，由 `git pull --ff-only` / `git push` 的默认解析给出真实结果。
- 分类是意图级的最佳努力：不同 Git 服务器/版本可能输出别的文本（尤其服务器端
  `remote:` 文案）。新增模式必须带单元测试，不能把分类当作 Git 协议保证。

### 3. 安全边界：argv、环境、凭据与输出

- 三个远端命令复用 `GitCliEngine::command(root)`：清除从进程继承的全部 `GIT_*`
  覆盖（含 `GIT_SSH_COMMAND`、`GIT_ASKPASS`、`GIT_CONFIG_*`、trace 等），设置
  `GIT_TERMINAL_PROMPT=0`、`LC_ALL=C`、`LANG=C`，`kill_on_drop(true)`，Windows
  上 `CREATE_NO_WINDOW`。远端命令 stdin 为 null，stdout/stderr 捕获；不经 shell，
  每个值是一个独立 argv。
- 参数守卫（application 先做 → `invalid_input`，不取写锁、不运行 Git；adapter 再做
  一次防御）：
  - remote 必须非空、不以 `-` 开头、不含控制字符；**HTTP(S) URL 不得包含
    userinfo**（`https://user:…@host`、`https://token@host`），因为那会把凭据放进
    argv，且 Git 常会在错误中回显 URL。`ssh://git@host/...` 的 userinfo 是登录名、
    `git@host:org/repo`（scp 风格）没有 URL userinfo、本地路径可含空格，这些都
    允许。branch 复用应用层完整 ref 名校验；adapter 另拒绝选项前缀、空白/控制
    字符、`..`、`@{`。
  - **不读取、不接收、不保存任何 token/password**：本切片没有 credential
    helper、askpass、OAuth、GitHub API、token 字段或 SQLite 变更。没有新增日志。
  - 远端 URL 里若配置了 userinfo（用户自己的仓库配置），Git 输出在越过 boundary
    前经 `remote_cli::redact_credentials`：任何 `scheme://...@` 的 userinfo 替换为
    `***@`；`Authorization:` 头的值替换为 `***`。命中文本包括错误 `message` 和成功
    `summary`（stdout+stderr，因为 Git 把 fetch/push 的 ref 摘要写在 stderr，pull
    的统计写在 stdout）。
  - 这是文本级安全网，不是通用 secret 扫描器。scp 风格 `git@host:path` 保留可读；
    第三方凭证助手或服务器在文本里回显的、非 URL/Authorization 形态的任意 secret
    无法靠模式保证识别。后续接入凭证助手时必须保持“凭据不落日志/SQLite/argv/URL”
    的产品约束，并且不启用 Git trace。
- `push` 不传 `--force`/`--force-with-lease`/`--delete`/`--set-upstream`；`pull` 只带
  `--ff-only`。失败只尝试一次：adapter 没有循环，service 没有重试分支，失败后调用方
  负责刷新和让用户决定是否重试。in-progress 操作守卫、revision 乐观并发与新
  revision 发布沿用现有写路径。
- 取舍：upstream 模式的 push 行为受用户/仓库 `push.default` 影响（Git 的默认是
  `simple`，也是 no-upstream 测试显式固定的值）；显式 `(remote, branch)` 目标不受
  该配置影响。若未来 UI 需要确定性，可优先传显式目标。
- 取舍：pull 不传 `--no-rebase`，但 `--ff-only` 本身禁止分叉后的 merge/rebase，
  所以不会出现冲突或编辑器；Git 的 `pull.rebase` 选择在 ff-only 下无副作用。

### 4. SSH 边界：本切片做到哪里

**已实现（只读发现）**：`crates/infra/src/ssh_keys.rs`

- `discover_ssh_public_keys(ssh_dir) -> io::Result<Vec<SshKeyCandidate>>`：非递归列出
  `<ssh_dir>` 下 `*.pub` 普通文件（按文件名排序），记录公钥路径、约定的同名私钥
  路径（去掉 `.pub`）及 `private_key_present`（仅存在性）。只查看目录项和文件
  元数据；**从不打开、解析、记录私钥或公钥内容**；不写 `.ssh`，不生成密钥。
- `ssh_directory(home)` 与 `default_ssh_directory()`（`HOME` 或 `USERPROFILE`），
  以及 `SshKeyCandidate` 模型。没有 UI 消费它，没有 service/port 接线；它是后续
  UI 的只读前置。

**明确未实现**（不得在报告/UI 中暗示可用）：

- 密钥生成（未调用 `ssh-keygen`，未生成 ed25519）；口令设置、备份、替换、吊销；
  `ssh-agent` 加载/解锁；`~/.ssh/config` 或 host key 管理。
- GitHub Authentication Key 登记（API 或网页流程）、密钥指纹展示/校验、OAuth、
  GitHub App、token 获取/存储/provider、credential helper/askpass。
- 提交签名、Signing Key 登记（SSH/GPG）。
- 真实 SSH 远端上的 fetch/pull/push；所有验证只用同机 bare 仓库。

**后续 keygen/登记必须满足的约束**（本切片不改变实现状态）：

1. 只有用户**明确同意**后才生成；生成前解释口令、备份、替换/吊销、丢失私钥的
   后果。使用系统 OpenSSH 的 `ssh-keygen`（或经过审查的库）生成 OpenSSH
   ed25519，不自行实现密钥派生/SSH 协议。
2. 私钥只留在本机用户约定的位置（默认 `~/.ssh`），不写 SQLite、仓库、日志、应用内
   明文配置，也不经网络/UI 日志发送。公钥仅在用户主动操作时展示/复制。
3. 登记是单独、显式的步骤：先支持用户把公钥登记为 GitHub 账号的
   Authentication Key（网页流程优先；API 要等产品身份与权限边界确定）；同一把密钥
   以后若用于提交签名，要按 GitHub 要求另行登记为 Signing Key，提交签名可选且与
   推送认证解耦。
4. 不用关闭 host key 校验、不实现 SSH 协议、不把用户已有密钥迁出系统
   `ssh-agent`/OpenSSH 的方式简化流程。
5. UI 必须区分“已登录/可推送”和“提交签名已启用”，不能用 SSH 推送授权推导签名
   状态。

### 5. 进度、取消与并发

- 进度模型（domain/contracts）已定义词汇，但本切片**不产生中间进度**：CLI adapter
  等命令完成后一次性返回 outcome，port 没有进度回调。后续流式实现需要解析
  `--progress` 的 stderr sideband（同时保持脱敏/有界），并新增 port 回调或 channel。
- 没有显式取消 API。命令设置 `kill_on_drop(true)` 且 stdin 为 null；丢弃 future
  会杀掉子进程（这是 tokio 语义），但未在桌面层测试/承诺“取消”行为。取消中途
  fetch/pull 可能已更新部分 remote-tracking ref；调用方仍需刷新真实状态。
- `updated` 的判定是操作特定的：fetch 比较前后 `refs/remotes` 快照（Git 对显式
  分支且无更新时仍打印 `FETCH_HEAD`，不能用 stdout 非空判断）；pull 比较前后
  `HEAD` oid；push 优先比较 remote-tracking refs，无本地跟踪 ref（remote 为 URL）
  时回退到成功输出（`Everything up-to-date` 视为未更新，否则含 `->` 视为已更新）。
- fetch 的 remote-tracking 快照探针失败时回退到 stderr 中非 `FETCH_HEAD` 的 `->`
  行；正常仓库中探针成功。pull 的 HEAD 探针在 unborn 时为 `None`（应用层已先拒绝
  unborn pull）。

### 6. 已验证 / 未验证

**实际验证（Windows、系统 Git 2.45.1.windows.1、Rust 1.100.1，本地 bare 仓库，
无网络）**：见本文末尾“验证记录”，最终整合者请以交付报告/提交中的实际结果为准。

**未验证 / 明确缺口**：

- 真实 SSH（`ssh://` 或 scp 风格）到任何服务器，包括成功认证、公钥拒绝、口令保护
  私钥、`ssh-agent`、host key 首次确认或变更。`GIT_TERMINAL_PROMPT=0` 不能阻止
  ssh 自己通过 tty 询问口令；本切片未处理。
- 真实 GitHub/GitLab/HTTPS 远端、网络代理/TLS/重定向/超时、OAuth、PAT、credential
  helper/askpass、仓库不存在与权限差异等服务器文案；相关分类仅由合成 stderr 单测
  覆盖，未对真实服务核对。
- `git pull --ff-only` 之外的分叉整合策略、冲突解决、rebase pull、force-with-lease、
  删除远端分支、设置 upstream、`--all`/prune/tags 选项、submodule、LFS、大仓库性能。
- UI/桌面手工验证（本切片不碰 `apps/desktop`）、取消/进度、macOS CI、跨平台路径
  与权限细节。
- keygen、口令、备份、吊销、GitHub 登记、提交签名：均未实现。

### 7. 后续计划

1. **主线整合**：本分支只改 `crates/domain`、`crates/contracts`、
   `crates/application`、`crates/infra` 与本文档。主线整合者更新
   README/DEVELOPMENT/implementation-progress/status-checklist/user-guide；这是
   library-only 切片，在 UI 接线前不要把它写成已完成的产品能力。
2. **UI 切片**（另行实施）：在 `apps/desktop` 加 Fetch/Pull/Push 入口，读取
   `status.branch.upstream`/ahead-behind 或让用户明确选择 remote/branch；成功用
   `RemoteSyncResultView` 的新 revision 更新界面并显示 `summary`；失败按
   `AppError::code()`/`recovery()` 本地化展示（认证、拒绝、不可达、其它），刷新
   真实状态但**不自动重放**；paused/detached/unborn 的前置拒绝转成可理解的文案；
   后续再接入 `RemoteProgress`、取消，并补 GPUI 交互测试。UI 文案/i18n 由 UI 切片
   负责，本切片不改共享文档或 locale。
3. **凭证管理**（另行决策）：
   - HTTPS：OAuth 仍暂缓到 GitHub App 注册与产品身份确定；恢复时默认系统浏览器
     授权，优先 GitHub App 细粒度短期令牌或经核验的等效流程，不用其他应用 client
     ID、不内嵌 client secret；token 只放系统钥匙串/凭证管理器，SQLite 只存引用和
     元数据，不进 URL/argv/仓库/日志；评估系统凭据助手（如 GCM）作为实现候选，不默认
     要求用户手工建 PAT。
   - SSH：在用户明确同意后做 keygen 流程（见第 4 节约束），登记和吊销走独立显式
     步骤；先用系统 OpenSSH/ssh-agent 验证真实远端，再把成功/拒绝/超时映射到现有
     四类错误；绝不关闭 host key 校验。
4. **契约演进**：如果进度/取消/多 remote 元数据需要独立生命周期，再从 `GitEngine`
   拆 `RemoteSyncEngine`；若 pull 要支持 merge/rebase，先定义明确的用户选择、冲突
   UX 和测试，不改变当前 ff-only 的默认语义。
5. **测试**：在显式 opt-in（环境变量门控、无凭据入库/日志）的测试夹具中补真实
   SSH/HTTPS 端到端；macOS CI 跑同一 `cargo test --workspace`；为 keygen 的“不写
   SQLite/日志/仓库、私钥不外传、需显式同意”增加负向测试。

## 验证记录

2027-01-02，Windows，Rust 1.100.1，系统 Git 2.45.1.windows.1。最终验证使用本 worktree
的本地 `CARGO_TARGET_DIR`（`F:\github\dove-home-team\github-desktop-rust-wt-ssh\target`）：
共享 target 在本切片验证期间被并行 worktree 的全量桌面测试并发重建，出现过旧的
`ghd-domain` artifact 覆盖导致的假编译失败（`unresolved import RemoteOperation`），
因此最终结果不采用共享 target，也不把它算作源码失败。

实际运行并通过（exit 0）：

- `cargo fmt --all -- --check`。
- `cargo clippy --workspace --all-targets -- -D warnings`。
- `cargo test -p ghd-infra -p ghd-application -p ghd-domain -p ghd-contracts`：
  - `ghd-application` 单元测试 13/13；其中新增 5 个远端用例测试：
    `remote_fetch_uses_the_explicit_target_and_publishes_a_new_revision`、
    `remote_authentication_failure_is_structured_and_attempted_once`、
    `remote_inputs_are_validated_before_any_adapter_call`、
    `remote_pull_and_push_guard_branch_state_and_paused_operations`、
    `remote_upstream_mode_passes_no_target_and_surfaces_git_classification`。
  - `ghd-contracts` 5/5（含新增 remote 视图 camelCase 序列化测试）。
  - `ghd-domain` 6/6（含新增 4 个 remote 模型/参数守卫测试）。
  - `ghd-infra` 单元测试 42/42（含新增 7 个 `remote_cli` 分类/脱敏测试与 4 个
    `ssh_keys` 只读发现测试）。
  - `ghd-infra` 集成测试 `tests/remote_sync.rs` 10/10（真实本地 bare 仓库，无网络）：
    - `fetch_updates_remote_tracking_refs_and_reports_whether_anything_changed`
    - `fetch_of_an_explicit_branch_updates_its_remote_tracking_ref`
    - `pull_fast_forwards_and_an_up_to_date_pull_is_a_no_op`
    - `push_fast_forwards_to_the_bare_remote_and_reports_up_to_date`
    - `non_fast_forward_push_is_rejected_and_the_remote_is_unchanged`
    - `diverged_pull_is_rejected_without_creating_a_merge`
    - `missing_upstream_is_classified_as_other_and_changes_no_refs`
    - `missing_remote_is_classified_as_unreachable`
    - `a_rejected_push_reaches_the_remote_once_and_is_not_replayed`（pre-receive hook
      记录尝试次数，断言恰好 1 次）
    - `adapter_rejects_unsafe_arguments_before_spawning_git`
  - `ghd-infra` 既有集成测试 `tests/repository_read_slice.rs` 75/75、
    `tests/sqlite_registry.rs` 18/18，无回归。
  - Doctests：`ghd_infra` 1/1；`ghd_application`/`ghd_contracts`/`ghd_domain` 0 个
    （均通过）。
- `tests/remote_sync.rs` 在共享 target 阶段先单独运行通过 10/10；随后本地 target 的
  最终全量命令再次通过 10/10（上表为本地 target 最终结果）。

未运行：`cargo test --workspace`（含 GPUI 桌面测试）与 `cargo build -p ghd-desktop`。
本切片未改 `apps/desktop`，没有桌面交互/手工 QA 证据。真实 SSH、HTTPS/GitHub 远端、
keygen、进度/取消均未验证（见第 6 节）。

主线整合：2027-01-02 合入 main（merge commit `642c3d7`）；整合后的全仓 fmt/clippy/test/build 结果见 [implementation-progress](../implementation-progress.md)。

## 后果

- 主线无需改 `apps/desktop` 即可通过现有 `RepositoryService` 调用远端用例；
  GitEngine 的默认方法保证旧实现和旧测试源码兼容。
- 在 UI 接入之前，远端能力仅以库/适配器形式存在。共享文档按约定未改，由整合者
  更新状态；请不要把本 ADR 当作已交付 UI 能力的证明。
- 主要风险：stderr 分类是启发式而非协议保证；pull 仅 ff-only 会比部分 Git 客户端
  更严格；没有真实 SSH/网络验证、没有进度/取消、没有 keygen/凭证管理。它们都已
  在本 ADR 中记为未实现/未验证，后续切片需要逐项补证。
