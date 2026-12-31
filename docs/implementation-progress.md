# 实施进度

> 对应计划：[实施推进计划](./implementation-roadmap.md)（Tauri 时期的长远景；当前桌面路线见 [ADR-0002](./adr/0002-gpui-native-desktop.md)）
>
> 最近更新：2026-12-31
>
> 当前阶段：GPUI 原生桌面壳 + 本地写入（文件级、多 hunk 与逐行选择/批量 Stage/Unstage、Commit/Amend/Discard；Branch Create/Switch/Delete；Merge/Rebase/Cherry-pick/Revert 启动、Rebase `--empty=drop|keep|stop` 与暂停原因提示、reword 暂停消息编辑、Cherry-pick 连续区间与 `--allow-empty`、Continue / Skip / Quit / Abort；冲突 stage / combined diff 查看、应用内冲突编辑、Take ours/theirs 与标记提示）

## 已完成

- [GPUI 原生桌面 ADR](./adr/0002-gpui-native-desktop.md)；[ADR-0001](./adr/0001-tauri-only-rust-business.md) 的 Tauri/WebView/React 部分已标记 Superseded
- Cargo workspace：`ghd-domain`、`ghd-application`、`ghd-contracts`、`ghd-infra`、`ghd-desktop`
- `apps/desktop` 已改为单一 Rust 二进制 + `gpui 0.3` / `gpui_platform 0.3`：
  - 仓库路径输入、Open/Refresh、自动打开命令行传入的仓库路径
  - 当前分支、HEAD、upstream、ahead/behind、根路径摘要
  - 分支 refs 列表与按分支读取历史
  - 本地分支写入：分支名输入 + Enter/Create 新建并切换；选中非当前本地分支后显示 Checkout/Delete；删除有内联确认与取消；远端分支只读
  - 操作状态与冲突流程：检测 merge/rebase/cherry-pick/revert 并显示横幅；本地分支 Merge；四种操作均提供 Continue / Quit / Abort，Rebase/Cherry-pick/Revert 额外提供 Skip（Merge 不显示 Skip，服务与适配器都拒绝）；Skip/Quit/Abort 都需内联确认且可取消，Continue 直接执行但受冲突与写前守卫约束；冲突文件行有 Mark resolved；冲突未清时 Continue 按钮视觉禁用且 handler 拒绝，不调用 Git；Skip 可在冲突时跳过当前步骤，Quit 清除操作状态但保留 index/worktree；多提交 rebase/cherry-pick Continue/Skip 会推进到下一处冲突或完成，再次冲突作为 Git 错误刷新展示；普通 Commit 在操作进行中被禁用并拒绝；操作进行中分支写入/Merge 启动被拒绝
  - Rebase 暂停边界：`RepositoryView.rebase_pause` 区分 `Conflict`、`Edit`、`Reword`、`Break`、`EmptyCommit` 与 `Other`；横幅显示对应 chip 与说明，冲突继续显示冲突文件计数且优先于其他原因；`Edit` 说明已应用提交在 HEAD、可外部编辑并 stage 后 Continue；`Break` 说明可检查后 Continue；`Reword` 显示由暂停时 `message` 播种的 **REWORD MESSAGE** 编辑器与 **Apply message & continue**，说明只改消息不改 tree/author，空消息在本地校验，草案在相同暂停的刷新后保留，成功后清空；`EmptyCommit` 说明无冲突且无 staged 变化，Continue/Skip 会丢弃空提交，并提供 **Keep empty & continue**；`Other` 使用通用说明（如已解决冲突且已有 staged 变化）。`Edit`/`Reword`/`Break` 隐藏 Skip，handler 与服务层都拒绝；Continue 仍仅在存在未解决冲突时禁用
  - Rebase `--empty` 模式：选中非当前本地分支后在 **Rebase onto** 面板选择 **Drop**（默认）/ **Keep** / **Stop**，并显示当前模式说明与 `--reapply-cherry-picks` 说明；切换选项只改本地状态，确认条记录 `empty_mode` 并展示对应 Git 参数；Cancel 保留模式，成功/刷新安装视图后回到 Drop。Stop 常在 empty commit 处以 Git 非零退出返回：保留干净暂停并同时展示错误与暂停横幅，用户可 Keep 或 Continue/Skip；确认启动前不发生 Git 写入
  - Cherry-pick 空提交选项：选中提交面板提供 `Cherry-pick only: preserve initially empty commits (--allow-empty)` 开关；单提交和区间启动都传入该标志；确认条与状态消息标明选项；Git 的该选项只保留本来为空的提交，不强制解决后变空的提交；成功后清空选择与开关
  - Cherry-pick 区间：普通点击选一端，Shift 点击同一历史列表中的另一端；仅接受加载历史内、最多 50 个、由父链验证的非 Merge first-parent 连续提交，按 oldest→newest 高亮并显示 `Cherry-pick range (N)`；区间模式隐藏 Revert、普通点击退出区间；越界/缺提交/跨 Merge 或非祖先端点被拒绝并保留旧选择；确认条列出数量与 oldest/newest 短 OID，取消不移除选择，成功后清空选择与区间
  - 冲突详情与侧选择：选中冲突文件后显示 CONFLICT 面板，读取 `git ls-files -u` + `git cat-file blob` 展示 base/ours/theirs stage；可切换到 Combined diff 查看 `git diff --cc` 的 hunk 头与原始父列前缀；缺失 stage、二进制内容和无 combined diff 的 unmerged path 有单独说明；现有 ours/theirs 提供 Take ours / Take theirs，确认后把该 stage 写入工作树，但不改索引，仍须 Mark resolved；base 与缺失 stage 不可选；工作树仍含冲突标记时显示非阻断提示；刷新、Mark resolved 后自动回到普通 staged diff
  - 冲突编辑：文本冲突载入 CONFLICT EDITOR（复用同一 GPUI Editor）；输入只改草稿。Save changes 先确认，确认后只替换工作树，索引仍 unmerged，仍须 Mark resolved；Discard draft 恢复加载/保存基线。未保存草稿阻止 Refresh、打开其他仓库、切换文件或 diff side、Take side、Abort 与其他仓库写入。保存前校验 revision、冲突路径与当前工作树文本基线；外部修改返回 `stale_state` 时刷新视图并保留草稿，用户可显式重试。缺失工作树可从空编辑器创建；二进制或非 UTF-8 工作树不打开文本编辑器
  - 操作入口：选中非当前本地分支显示 Rebase onto 与空提交模式选择；历史行可选中并显示 Cherry-pick / Revert，Shift 点击可建立 Cherry-pick 区间；启动动作先显示内联确认条（Cancel 不执行 Git，Confirm 才调用服务）；不可用状态有说明（unborn/detached、Merge 提交）；成功后清空提交选择/区间并刷新当前分支历史
  - 变更文件列表、文件级 Stage/Unstage、staged/unstaged 两侧 diff 切换
  - 安全 Discard：仅丢弃文件的 unstaged 改动；跟踪文件从索引恢复（保留 staged 内容），未跟踪文件删除；先显示内联确认，可取消；staged-only、冲突、rename/copy 不提供入口
  - hunk 头、上下文/增删行、二进制提示、diff 读取错误内联展示
  - 单 hunk 与多 hunk 批量 Stage/Unstage：仅对 `Modified` 文本文件，Unstaged diff 的每个 hunk 头显示 **Select**/**Selected** 与 **Stage hunk**，Staged diff 显示对应 **Unstage hunk**；使用 `select-hunk-{i}`、`stage-hunk-{i}`/`unstage-hunk-{i}` 与 `hunk-header-{i}` debug selector。选中的 hunk 以升序 BTreeSet 保存，diff 上方固定批量条显示 `{N} hunk(s) selected`、**Clear selection**（`clear-hunk-selection-button`）与 **Stage selected hunks (N)**/**Unstage selected hunks (N)**（`stage-selected-hunks-button`/`unstage-selected-hunks-button`）。单选按钮仍立即应用单个 hunk；批量操作发送选中的全部索引与当前 `FileDiffView::diff_fingerprint()`，由服务一次校验并合为一个补丁。点击、清除、切换文件、切换 diff side、Refresh/写后重载都会清空选择；全部 unstaged hunk 已 staged 后视图自动切到 Staged diff，全部 staged hunk 已 unstage 后自动切回。binary、冲突、Added/Deleted/Renamed/Copied/TypeChanged/untracked 不显示按钮；fresh diff 不匹配、任一 hunk 越界或空选择批量请求以 `invalid_input` 拒绝并刷新
  - 逐行选择与批量 Stage/Unstage：`Modified` 文本文件的每条新增/删除行显示复选框（`select-line-{hunk}-{line}` debug selector），Context/Note 行没有控件；点击进入行模式，固定批量条显示 `{N} line(s) selected`、**Clear selection**（`clear-line-selection-button`）与 **Stage selected lines (N)**/**Unstage selected lines (N)**（`stage-selected-lines-button`/`unstage-selected-lines-button`）。hunk 选择与行选择互斥：选 hunk 清空 `selected_lines`，选行清空 `selected_hunks`；`selected_lines: BTreeSet<DiffLineSelection>` 随 diff 装载清空（切换文件/diff side、Refresh、写后重载）。行选择可跨 hunk，发送 `DiffLineSelection { hunk_index, line_index }` 与当前 `FileDiffView::diff_fingerprint()`，由服务一次校验并合为一个补丁；行模式下 hunk 批量按钮不显示
  - 提交信息、amend、staged/conflict 计数和提交按钮禁用态；被禁用按钮的点击在 handler 入口被守卫，不会调用服务或刷新 revision
  - 全局错误横幅、状态栏、编辑中/写失败的刷新流程
- 已删除 Tauri 壳、`src-tauri`、HTML/CSS/JS 页面、`package.json`、`package-lock.json`、`node_modules`、Tauri CLI 配置与 `tauri`/`tauri-build` 依赖
- 已删除仅服务 WebView 的 `ts-rs` 依赖、生成测试和 `crates/contracts/bindings`；CI 不再安装 npm 包或运行 Tauri 构建
- 文本输入采用从 GPUI 0.3 示例适配的 `Editor`：焦点、光标闪烁、插入/删除、Home/End/方向键、Unicode 字素边界、剪贴板粘贴、平台 `EntityInputHandler`/IME 桥；路径框与分支名框单行，提交信息框与冲突编辑器多行
- GPUI 交互测试：使用 `test-support`、`VisualTestContext` 与真实临时 Git 仓库在无窗口测试环境驱动实际 GPUI 元素（点击、键盘、剪贴板）；关键控件带 debug selector
- 领域模型与 camelCase serde 契约（纯 Rust，供应用边界和测试使用）
- 只读：仓库发现、status、本地/远程 refs、历史、staged/unstaged 单文件 diff
- 解析 status、branches、history、diff；覆盖真实仓库、二进制、未合并、未跟踪、unborn、detached HEAD 等
- `RepositoryCoordinator`：按 Git common dir 串行化写入；linked worktree 共用同一个写键
- `RepositoryView.revision`（`u32`）：写命令的乐观并发 token；每次快照更新递增
- 写前校验：旧 revision 拒绝、重新读取 status 检测外部漂移、冲突/空消息/无暂存拒绝
- Git CLI 写入：文件级 stage/unstage/discard、commit、amend；跟踪文件 discard 使用 `git restore --worktree`（保留 index），未跟踪文件使用不带 `-x` 的 `git clean -f -- <path>`；分支使用 `git switch -c <name>`、`git switch --no-guess <name>`、`git branch -d -- <name>`；merge 使用 `git merge --no-edit --no-stat <name>`；操作启动使用 `git rebase --no-autostash --empty=<drop|keep|stop> --reapply-cherry-picks <branch>`、`git cherry-pick [--allow-empty] <oid>...`、`git revert --no-edit <oid>`（设置 `core.editor=true` 防交互）；Take ours/theirs 使用 `git checkout --ours/--theirs -- <path>`（只更新工作树）；Continue 中 Merge 使用准备好的 MERGE_MSG 执行 `git commit --no-edit`，Rebase/Cherry-pick/Revert 使用 `git -c core.editor=true <operation> --continue`；Keep empty & continue 先执行 `git commit --allow-empty --no-edit --reuse-message=<stopped-sha>`（保留原消息与作者），再执行 `git rebase --continue`；Abort 分别使用 `git merge/rebase/cherry-pick/revert --abort`；Mark resolved 通过 `git add` 暂存解决内容，不提交；消息经 stdin 传入；unborn 仓库 unstage 使用 `git rm --cached`。应用内冲突编辑直接写工作树文本（非 Git 命令），只接受仓库内、UTF-8 路径、父目录可解析到仓库内的普通非符号链接文件，不提供强制越界写入
- 单 hunk 与多 hunk 原始 patch 写入：`GitEngine::apply_hunks(root, path, old_path, source_staged, hunk_indices)` 使用与读取 diff 共用的 `diff_command`（`--no-optional-locks --literal-pathspecs diff --no-color --no-ext-diff --patch --unified=3 [--cached] -- <path> [old_path]`）；`diff_parser::extract_hunks_patch` 从原始 stdout 中取一个文件头和指定 hunk，索引排序去重，拼成一个仍按文件顺序排列的补丁，保留原始字节（CRLF、`\ No newline at end of file`），再以 stdin 传给 `git apply --cached -`；`source_staged=true` 时加 `--reverse`。单 hunk 操作就是一个单元素切片，批量操作不会逐个 apply 产生 hunk 位置漂移。combined diff 或多文件 patch 被拒绝，无 hunk 或任一索引越界返回 `None` 且不写 index。单测覆盖字节保留、乱序索引去重和单文件头输出、越界、combined/多文件、binary 无 hunk。
- 逐行原始 patch 写入：`GitEngine::apply_lines(root, path, old_path, source_staged, line_selections: &[DiffLineSelection])` 使用同一 `diff_command` 读原始 diff，`diff_parser::extract_lines_patch` 合成单文件补丁。`source_staged=false` 时未选删除转上下文、未选新增剔除，补丁把 index 推进到只含选中增删行的中间状态；`source_staged=true` 时构造从当前 index 往 HEAD 退回选中行的正向补丁（选中新增变删除，选中删除变新增），不再传 `--reverse`。两种方向都保留原行顺序与原始字节（CRLF、`\ No newline at end of file`），按选中集合重算 hunk 的 old/new count 与 new_start（含零计数和跨 hunk 累计 delta），再以 stdin 传给一次 `git apply --cached -`。上下文/Note 目标、越界、combined/多文件、缺失行会被拒绝；若补丁会改写未选中的 no-final-newline 边界（`UnsupportedLineSelection`）也不能应用，服务层先行以 `invalid_input` 拒绝。
- 分支输入/状态守卫：应用层按 Git ref 规则校验新建名（选项型、空白/控制符、`..`、`@{`、`.lock`、点开头段等拒绝）；重复名、当前分支、unborn、远端引用都返回 `invalid_input`；检查的是 Git 当前分支列表，不冒用旧 UI 状态
- 操作状态检测：`RepositoryOperation::{Merge, Rebase, CherryPick, Revert}` 加入领域模型并进入 `RepositoryView.operation`；按 worktree git-dir 的 `rebase-merge`/`rebase-apply`、`MERGE_HEAD`、`CHERRY_PICK_HEAD`、`REVERT_HEAD` 检测；分支写入、Merge/Rebase/Cherry-pick/Revert 启动与普通 Commit 在操作进行中会被 `invalid_input` 拒绝；Continue/Abort/Skip/Quit 从当前 Git 状态取实际操作，Merge-only 用例仍拒绝其他类型
- Rebase 暂停分类：领域模型新增 `RebasePauseKind::{Conflict, Edit, Reword, Break, EmptyCommit, Other}`、`RebasePause { kind, commit_oid, subject, message }`，契约新增 `RebasePauseView` 并挂到仅 Rebase 可用的 `RepositoryView.rebase_pause`。`GitEngine::rebase_pause_state` 读取 git-dir 的 `rebase-merge`：存在 `amend` → Edit；`done` 最后一条指令为 `break`/`reword` → Break/Reword；否则若有 `stopped-sha` 且最后指令为 `pick`，以 `git diff --cached --quiet` 判断 index 是否等于 HEAD（exit 0）→ EmptyCommit，否则 Other；无 `rebase-merge` 但有 `rebase-apply` → Other；无 rebase 状态 → None。subject 取 `message` 文件首行、message 保存完整准备消息、commit_oid 取 `stopped-sha`。`build_view` 只在 operation 为 Rebase 时附加，并把 fresh status 存在冲突文件的情况覆盖为 Conflict；冲突优先于 edit/empty 等信号。
- Rebase 空提交与暂停控制：领域新增 `RebaseEmptyMode::{Drop, Keep, Stop}`；`rebase_branch_with_empty_mode(repository_id, expected_revision, full_name, mode)` 沿用原写前校验（unborn/detached/operation/目标分支/本地且非自身）后，把 `--empty=<mode> --reapply-cherry-picks` 交给适配器；原 `rebase_branch` 保持为 Drop 包装。`keep_empty_rebase_commit(repository_id, expected_revision)` 要求写锁/revision 下实际为 Rebase、pause kind 恰为 EmptyCommit 且无冲突，再调用适配器的 commit+continue，任何后续冲突仍作为 Git 错误刷新；`skip_operation` 除 Merge 外还拒绝 Edit/Reword/Break 这三种 Rebase 暂停（返回 `invalid_input`），Continue 仍只要求无冲突。Continue/Skip 在 EmptyCommit 暂停仍由 Git 丢弃空提交（测试覆盖）；keep 路径不提前写入直到用户点击
- Rebase reword 消息服务：`GitEngine::amend_reword_commit(root, message)` 用内部共享的 stdin commit helper 执行 `git -c core.editor=true commit --amend --only --file -`；`--only` 避免把已 staged 内容并入该提交，`--amend` 保留原 tree 与作者。`reword_paused_commit(repository_id, expected_revision, message)` 先 `trim` 并拒绝空消息，再经写锁/fresh status/revision 校验实际为 Rebase、pause kind 恰为 Reword 且无冲突，调用 amend 后走 `continue_operation(Rebase)` 并发布快照；后续冲突作为普通 Git 错误刷新。桌面只在 Reword 暂停把主按钮切为 **Apply message & continue**，用暂停的 `message` 播种 **REWORD MESSAGE** 编辑器；同 target 刷新保留草案，成功/离开 Reword 后清空，空消息在本地显示 `invalid_input`，不调用 Git。
- 冲突读取：`GitEngine::conflict_details` 解析 `git ls-files -u -z` 的 stage 1/2/3，并按 OID 读取 blob；同时读取工作树字节，调用 `git diff --cc` 并用 `parse_combined_diff` 解析 `@@@` hunk 头和每父列前缀，二进制/`* Unmerged path` 单独标记；`ConflictDetailsView` 映射 base/ours/theirs 文本（NUL 或无效 UTF-8 不显示）、`worktree_text`/`worktree_is_binary` 与 combined diff；工作树冲突标记提示为领域纯函数，仅作启发式提示，不改变写操作判定
- 冲突侧选择服务：`take_conflict_side` 在写锁与 revision 校验后确认路径仍 conflict、目标 stage 在当前 `conflict_details` 中存在且为 ours/theirs，再调用 `git checkout --ours/--theirs`；写后发布新 revision 并重新读取 stage/combined diff/worktree 提示；base、缺失 stage、非冲突路径与 stale revision 都在 Git 命令前拒绝
- 冲突编辑服务：`save_conflict_worktree_file(repository_id, expected_revision, path, expected_worktree_text, text)` 在写锁、revision 和 fresh status 校验后，再次确认路径仍 conflict 且 unmerged stages 仍存在；当前工作树内容必须与编辑器载入的基线完全一致（缺失文件对应 `None`）。基线不一致时递增 revision 并返回 `stale_state`，不写磁盘；一致时才写入 UTF-8 文本（拒绝 NUL）并发布新 revision。保存不调用 stage，索引保持 unmerged，随后仍需 `mark_conflict_resolved`；非冲突/已 resolved 路径在写入前拒绝
- 操作控制与选项：`continue_operation` 仍要求当前没有冲突；`skip_operation` 在写锁/revision/实际 operation 校验后拒绝 Merge，调用 `git rebase --skip`、`git cherry-pick --skip` 或 `git revert --skip`；`quit_operation` 对四类调用对应 `--quit`，不要求冲突清零，写后可能仍是 conflict 状态但 `operation=None`，不会恢复原分支/HEAD 或丢弃 index/worktree；两者成功都发布新 revision，失败由调用方刷新真实状态且绝不自动重试。`cherry_pick_commit(..., allow_empty)` 仅在 `true` 时附 `--allow-empty`；其他操作不传入不支持的标志
- Cherry-pick 区间服务：`cherry_pick_commits(repository_id, expected_revision, oids, allow_empty)` 先校验非空、最多 50 个且每个 OID 为完整十六进制；写锁/fresh status/revision 后检查分支和 operations，再逐个读取 commit，拒绝任何 Merge commit，并要求后一项的唯一 parent 恰为前一项；通过后把校验过的 oldest→newest OID 列表交给 `git cherry-pick [--allow-empty] <oid>...`。`cherry_pick_commit` 是单个 OID 的薄包装；任何后续冲突沿用现有 Continue/Skip/Quit/Abort，手动 Abort 可由 `abort_operation` 清理
- 写后总是重新读取状态并发布新 revision；提交失败不自动重试，由 UI 刷新真实状态后让用户决定
- 单 hunk 与多 hunk 暂存服务：`stage_hunks(repository_id, expected_revision, path, hunk_indices, expected_diff_fingerprint)` 与 `unstage_hunks(...)`（`stage_hunk`/`unstage_hunk` 保留为单元素切片包装）在写锁/fresh status/revision 后要求文件仍对应正确 side、无冲突、`FileChangeKind::Modified`；拒绝空索引切片，对索引排序去重并逐一检查界内；读取 fresh diff 并转 `FileDiffView`，拒绝 binary，要求 `diff_fingerprint()`（对 path、side、binary、added/removed 计数、hunk 元数据与每行 kind/行号/内容做确定性 FNV-1a）等于 UI 携带值；任一校验失败都返回 `invalid_input`，不调用 apply。通过后仅调用一次 `GitEngine::apply_hunks` 应用选中集合，并发布新快照。该指纹检查捕获 `status` flags 不变但工作树 diff 内容已变化的外部编辑；只支持 Modified，不支持 Added/Deleted/Renamed/Copied/TypeChanged/untracked/conflicted/binary
- 逐行暂存服务：`stage_lines(repository_id, expected_revision, path, line_selections: &[DiffLineSelection], expected_diff_fingerprint)` 与 `unstage_lines(...)` 复用 `prepare_partial_change` 的写锁/fresh status/revision、无冲突、`Modified`、非 binary 与 fingerprint 校验；拒绝空切片、越界 hunk/line、Context/Note 目标，以及会改写未选 no-final-newline 边界的选择（均 `invalid_input`，不调用 apply）。`DiffLineSelection` 领域值类型按 `(hunk_index, line_index)` 排序去重，通过后仅调用一次 `GitEngine::apply_lines` 并发布新快照。只支持 Modified，不支持 Added/Deleted/Renamed/Copied/TypeChanged/untracked/conflicted/binary
- 更新了 README、CI 和本进度；历史长文档顶部已标注其 Tauri/WebView 部分被 ADR-0002 取代

## 当前验证证据

- `cargo fmt --all -- --check`：通过
- `cargo clippy --workspace --all-targets -- -D warnings`：通过
- `cargo test --workspace`：**137 个测试通过**（桌面 crate 40 个，其中 35 个 GPUI 交互测试；infra 单元 23 个、真实仓库集成 61 个）
  - 含真实仓库的 stage/commit/amend
  - 真实仓库单 hunk 暂存：两个分隔 hunk 的文件中先 `stage_hunk(0)` → index 只含第一处改动、工作树仍含两处（`MM`）；旧 fingerprint 被 `invalid_input` 拒绝且 index 不变；重新读取后 stage 剩余 hunk → 两项都 staged 且 unstaged diff 为空；读取 staged diff 后 `unstage_hunk(0)` → 只剩第二处 staged（`MM`）；再 unstage 剩余 hunk → 回到纯 unstaged、工作树始终不变；每一步核对 index/worktree/diff/status
  - 真实仓库多 hunk 批量：30 行文件改第 2/15/28 行形成 3 个 hunk；`stage_hunks(&[0, 99])` 因混合有效/越界索引被 `invalid_input` 拒绝且 index 不写；`stage_hunks(&[2, 0, 2])` 去重排序后只把第 1、3 个 hunk 写入 index（第 2 个仍在 unstaged，状态 `MM`）；旧 fingerprint 再提交被 `invalid_input` 拒绝；stage 剩余 hunk 后全部 staged，读 staged diff 后 `unstage_hunks(&[2, 0])` 只反向应用第 1、3 个 hunk（只留第 2 个 staged，状态 `MM`）；再 unstage 剩余 hunk 回到纯 unstaged，全程工作树字节不变；空索引切片批量请求被 `invalid_input` 拒绝且 index 不变
  - 真实仓库逐行暂存：同一三 hunk fixture 中，空选择、hunk 99、line 99、Context 行被 `invalid_input` 拒绝且 index 不写；`stage_lines` 对乱序重复的 `[line28 新增, line15 删除, line2 新增, line2 新增]` 去重排序后，index 保留 line2 旧行并追加 `line 2 changed`、删除 line15 旧行而不加其新增、保留 line28 旧行并追加 `line 28 changed`（`MM`）；旧 fingerprint 再提交被拒绝且 index 不变；staging 剩余 3 条变更行后全部 staged；`unstage_lines` 选 line2 新增与 line15 删除后只撤销这两个改动（line2 旧行仍处于 staged 删除、line15 旧行恢复且 staged 新增仍在），再选 line28 的删除+新增加以 unstage，完整恢复 line28；全程 worktree 不变
  - 真实仓库 hunk 指纹/边界：外部改动工作区但 status flags 不变时旧 fingerprint 被 `invalid_input` 拒绝且不写 index；无 staged 时 unstage hunk 被拒；hunk 索引 99 越界被拒；binary modified 与 staged added 文件被拒；CRLF + 无结尾换行文件能成功 stage hunk，index blob 保留原始 CRLF 字节和缺失结尾换行
  - 真实仓库逐行 CRLF/no-newline：CRLF 且无结尾换行文件只 stage `SECOND` 新增后 index blob 保留 CRLF/缺失换行字节，unstage 该新增恢复原 blob；旧无换行行替换为新行时，单独 stage 新增行或单独 unstage 删除行被 `invalid_input` 拒绝；先 stage 删除行、再 stage 新增行、随后只 unstage 新增行均可成功，worktree 始终不变。binary/added 文件的 `stage_lines`/`unstage_lines` 也被拒
  - 旧 revision 提交不落盘
  - 外部修改导致状态漂移并拒绝写入
  - 首个提交前 unstage 保留工作树文件
  - linked worktree 共享写锁键
  - 真实仓库 Discard：保留 staged 内容、只丢弃 unstaged、删除指定未跟踪文件并保留 ignored 文件、旧 revision 不删除文件
  - 真实仓库分支：新建并切换、checkout、安全删除 merged 分支；unmerged 分支被 `git branch -d` 拒绝且引用保留；当前分支/远端/非法名/重复名/unborn 被应用层拒绝
  - 真实仓库 Merge：fast-forward 成功；冲突后返回失败并显示 `operation=Merge`；冲突未清时 Continue 被 `conflicted_changes` 拒绝；Mark resolved 只暂存不提交；Continue 生成双父提交；Abort 恢复原 HEAD/工作树；marker 检测覆盖 rebase/merge/cherry-pick/revert
  - 真实仓库 Rebase/Cherry-pick/Revert：冲突未清拒绝 Continue；Mark resolved；Rebase 与 Cherry-pick 多提交序列每次 Continue 推进到下一处冲突或完成；Rebase/Cherry-pick 在部分推进后 Abort 回滚到操作前 HEAD/文件；Revert Continue 生成回滚提交、Abort 恢复；无 operation 时 Continue/Abort 被 `invalid_input` 拒绝；Rebase 中普通 Commit 被拒绝
  - 真实仓库 Rebase 暂停分类：冲突时 `rebase_pause.kind=Conflict` 且带 subject/oid，冲突未清时 keep-empty 被 `invalid_input` 拒绝；Mark resolved 后若有 staged 变化为 `Other`、继续遇到第二处冲突又为 `Conflict`，完成时为 `None`
  - 真实仓库交互式 rebase 暂停：用 `GIT_SEQUENCE_EDITOR` 脚本和 `GIT_EDITOR` 产生 edit（`amend`）、break（`done`）、reword 编辑器失败三种暂停，service 分别分类为 Edit/Break/Reword 并给出 subject/oid（适用时）；edit 处 `skip_operation` 被 `invalid_input` 拒绝且不改变 detached HEAD；三种暂停的 `continue_operation` 都完成 rebase，reword 路径保留 Git 准备好的原消息
  - 真实仓库 reword 消息：reword 编辑器失败暂停的 `RebasePause.message` 含完整准备消息；空白消息被本地 `invalid_input` 拒绝且 HEAD 不变；应用多段新消息后 rebase 完成，subject/body 正确，reword 后提交的 tree、原作者与 author date 与暂停时相同，提交对象改变且工作树干净；完成后再次应用为 `invalid_input`；冲突暂停调用 reword 消息应用被 `invalid_input` 拒绝（此前的分类/Continue 测试仍保留）
  - 真实仓库 `--empty` 模式：同一 clean cherry-pick fixture 下 Drop 完成且 log 为 `feature later/main same change/base`，Keep 完成且保留空 tree 的 `feature same change`（log 四项）；Stop 返回 `git_command_failed` 但留下无冲突、无 staged、HEAD 在 main 的 Rebase，`rebase_pause.kind=EmptyCommit`；`keep_empty_rebase_commit` 保留原消息/原作者并继续，rewritten empty commit 的 tree 等于其父 tree；Stop 暂停处 Continue 和 Skip 都会丢弃空提交并完成后续提交
  - 真实仓库冲突解决后变空：rebase 冲突以 HEAD 内容解决后 pause 分类为 EmptyCommit（index 等于 HEAD），显式 `keep_empty_rebase_commit` 保留空提交并继续应用后面的提交；已解决的冲突若仍有 staged 变化则分类为 Other
  - 真实仓库冲突详情：三方内容冲突的 base/ours/theirs 文本；add/add 缺 base；modify/delete 缺 ours 且工作树保留 theirs 不含标记；二进制 stage 标记为 binary；编辑工作树后标记提示清除但 stage 不变；Mark resolved 后查询冲突详情被 `invalid_input` 拒绝
  - 真实仓库 combined diff：三方冲突的 hunk 头/父列前缀与冲突标记内容；add/add 的 combined diff；modify/delete 返回 unmerged path；二进制冲突标记为 binary；解析器单测覆盖 CR、两个父列与无 newline 标记
  - 真实仓库 Take side：Take ours/theirs 后工作树等于所选 stage、status 仍为 `UU`、operation 仍暂停；缺失 stage 被拒绝且工作树不变；base、非冲突路径、stale revision 被拒绝；随后 Mark resolved 并可继续 Merge
  - 真实仓库冲突编辑：文本详情提供 `worktree_text` 并区分二进制；保存后工作树等于编辑内容、status 仍 `UU`、operation 仍暂停、index stages 不变、marker 提示更新；旧 revision 与外部改动（status 仍 `UU`）均以 `stale_state` 拒绝且不覆盖；刷新后用新基线保存成功；非冲突/已 resolved 路径被拒绝；Mark resolved 后 Continue 提交编辑内容
  - 真实仓库冲突编辑（缺失工作树）：移除工作树文件后详情标记 `worktree_present=false`、`worktree_text=None`，而 unmerged index 仍在；`expected_worktree_text=None` 保存可重建文件，文件仍是 conflict，随后 Mark resolved/Continue
  - 真实仓库操作入口：Rebase 将当前分支改写到目标分支之上且目标不变；Cherry-pick/Revert 生成新提交且源分支不变；从服务启动冲突后刷新到对应操作并可 Abort 恢复；拒绝短/非法 OID、对自身 Rebase、Cherry-pick/Revert Merge 提交；Merge 暂停期间不能启动新的 Cherry-pick/Rebase
  - 真实仓库操作控制：Merge `--skip` 被拒且 Merge 保持暂停；Merge `--quit` 后 operation 清空但 HEAD 不变、`UU` 与冲突 stages/worktree 完整保留；Rebase `--skip` 跳过冲突补丁并继续重放后续提交，目标分支不变且最终整洁；Rebase `--quit` 后 HEAD detached 在原 main 提交、原 feature 引用不变、冲突与 `UU` 保留且无 operation；Cherry-pick/Revert `--skip` 清除当前冲突步骤且不创建提交；Cherry-pick/Revert `--quit` 清操作状态但保留冲突和 `UU`；无暂停状态时 Skip/Quit 返回 `invalid_input`，过期 revision 的 Skip 返回 `stale_state`
  - 真实仓库 Cherry-pick `--allow-empty`：不带选项的初始空提交返回 `git_command_failed` 并留下可 Abort 的 `CHERRY_PICK_HEAD`；清理状态后带选项成功创建新提交，`parent=main`、`tree=main`、subject 保留、源分支不变且工作树干净
  - 真实仓库 Cherry-pick 区间：oldest→newest 三个提交按序应用到 main，log/parent/files 均正确且源分支不变；倒序、缺中间项和过期 revision 被拒且 HEAD/工作树不变；空列表、短 OID、超过 50 个、包含 Merge commit、跨 Merge/缺父链的列表均 `invalid_input`；含冲突的区间停在 CherryPick，再调用 `skip_operation` 跳过冲突首项并成功应用后续提交
  - 真实仓库 Cherry-pick 区间 `--allow-empty`：区间首项为初始空提交时默认失败并留下可 Abort 的 CP 状态；显式选项下两个提交均被保留/应用，新空提交的 tree 与 main 一致，源分支不变
  - 单测：`extract_hunks_patch` 保留选中 hunk 的 CRLF 与 `\ No newline at end of file` 原字节、仅拼接一个文件头和指定 hunk；乱序请求 `[1, 0]` 仍按文件顺序输出且只有一个 `diff --git`；越界或 `[0, 2]` 混合越界返回 `None`；拒绝 combined diff 与多文件 patch，binary 无 hunk 返回 `None`
  - 单测：`extract_lines_patch` 对跨 hunk 的选中增删行重算 count/start（未选删除转上下文、未选新增剔除），unstage 方向生成 index→部分回退的正向补丁并保持行序；保留 CRLF/no-newline 字节；Context 目标和缺失/越界行被拒；旧无换行行替换时对单独新增/单独回退删除选择返回 `UnsupportedLineSelection`，而选删除或选新增的可行方向成功
  - 桌面编辑器单行规范化与 Unicode 字素边界
  - GPUI 交互：路径输入后 Enter 打开、文件 diff 选择、Stage/Unstage、多行 Commit、Amend
  - GPUI 交互：两个分隔 hunk 的 Modified 文件在 Unstaged diff 出现 `stage-hunk-0`/`stage-hunk-1`；stage hunk0 后仅第一处进 index、worktree 不变且仍是 Unstaged diff 的 1 个 hunk（`stage-hunk-1` 消失）；再 stage 剩余 hunk 后自动切换 Staged diff（出现 `unstage-hunk-0`/`unstage-hunk-1`，Stage 按钮消失）；unstage hunk0 后仍为部分 staged 且 Staged diff 只剩 1 hunk；再 unstage 剩余 hunk 后自动切回 Unstaged diff（2 hunks、只剩 Stage hunk 按钮）；逐步核对 diff/models/status/index/worktree
  - GPUI 交互多 hunk：三 hunk Modified 文件有 `select-hunk-0/1/2`，初始没有批量按钮；点击 Select 后显示选择数/批量按钮，再次点击同一 hunk 或 **Clear selection** 清空并收起批量条。重新选中 hunk0、滚动 `diff-scroll` 后选中 hunk2，**Stage selected hunks** 一次只把第 1、3 处写入 index，剩余 unstaged diff 1 个 hunk、选择清空且按钮消失；只有 `MM` 时选中 hunk 再切到 Staged diff 会清空选择（2 个 staged hunk）；全部 staged 后选中 hunk 再点 Refresh 会清空选择且保留 3 个 staged hunk；随后 **Unstage selected hunks** 只反向应用选中的第 1、3 个 hunk，只剩第 2 个 staged，worktree 始终不变
  - GPUI 交互逐行：三 hunk Modified 文件为每条增删行显示 `select-line-h-l` 复选框（Context 行无控件）；点击行后进入行模式且 hunk 批量按钮消失，点击 hunk `Select` 会清空行选择并切回 hunk 模式，点击行又清空 hunk 选择；再次点击行、**Clear selection**、Refresh、切换 diff side 均清空行选择。跨 hunk 勾选 line2/line28 新增并 **Stage selected lines**，index 只加入这两个新增行且仍 `MM`（旧行与未选 line15 改动保留）；全部改行也通过行选择 stage 至 `M `。在 staged diff 勾选 line2 新增与 line15 删除并 **Unstage selected lines**，撤销这两个改动、保留其他 staged 改动；检查 index/worktree/status、按钮与 auto-side 切换
  - GPUI 交互：分支选择切换历史、staged/unstaged diff 切换
  - GPUI 交互：文本框退格删除、Ctrl+V 粘贴路径后 Enter 打开
  - GPUI 交互：路径、分支名、提交信息三个输入框焦点切换；Backspace/Enter/输入只影响当前焦点，值互不串扰；剪贴板 CRLF 多行提交信息被归一化并成功提交
  - GPUI 交互：过期提交返回 `stale_state` 后刷新真实状态、保留错误/消息且不自动重放
  - GPUI 交互：Discard 先确认/可取消；确认后才改磁盘；保留 staged 内容；删除未跟踪文件；staged-only 行无 Discard 按钮
  - GPUI 交互：禁用 Commit 点击为空操作；空白消息只做本地校验，不产生新快照、不调用提交
  - GPUI 交互：分支名 Enter 创建并切换、Checkout、Delete 的取消/确认、输入清空、HEAD/列表/revision 检查
  - GPUI 交互：Merge 冲突 → 横幅与冲突按钮出现 → 冲突未清时点击 Continue 为空操作 → Mark resolved → Continue 生成双父提交
  - GPUI 交互：Abort merge 先取消/再确认；确认后恢复 pre-merge HEAD/文件，operation 清空
  - GPUI 交互：Rebase 两处冲突 → 冲突中 Continue 为空操作 → 两次 Mark resolved/Continue（首次刷新到第二处冲突）→ 完成并核验提交历史与 branch；Rebase 的 Abort 取消/确认恢复原 branch/HEAD/工作树
  - GPUI 交互：Cherry-pick 冲突 Mark resolved/Continue，Revert 冲突 Mark resolved/Continue；核验新提交、工作树、history 与 operation 清空
  - GPUI 交互：Rebase 进行中点击普通 Commit 按钮为空操作，不产生提交或新 revision
  - GPUI 交互：选中冲突文件显示 base/ours/theirs 与标记警告；外部编辑后刷新清除警告但仍需 Mark resolved；Mark resolved 后冲突面板切回 staged diff
  - GPUI 交互：冲突面板在 Stages 与 Combined diff 之间切换；Combined diff 显示 hunk 头与父列前缀，切换不调用 Git、不产生新 revision、不清除已有错误
  - GPUI 交互：Take ours 先出现确认条，取消不改工作树/revision；确认后工作树等于 ours 但仍 conflict，随后 Take theirs、Mark resolved 并继续 Merge
  - GPUI 交互：冲突编辑器载入工作树文本；未保存草稿时 Refresh 与 Take side 被拒绝且保留草稿；Save changes 的 Cancel 不写盘、Discard draft 恢复基线；清空后输入多行解决内容，确认保存后工作树更新但文件仍 conflict/status 仍 `UU`，revision 递增；随后 Mark resolved 与 Continue 使用编辑内容并生成双父提交
  - GPUI 交互：在 Save changes 确认前由外部修改冲突文件，确认返回 `stale_state` 并刷新真实基线，草稿与错误保留；随后用户显式重试保存成功，不自动重放
  - GPUI 交互：二进制工作树冲突不显示文本编辑器与保存/丢弃控件，显示不可编辑说明，且不会设置编辑器路径/基线
  - GPUI 交互：Cherry-pick 冲突时 Skip 先出现内联确认；Cancel 后工作树/HEAD/operation/revision 全不变；Confirm 后冲突和 cherry-pick 状态清空且无新提交；Merge 横幅没有 Skip 按钮
  - GPUI 交互：Merge Quit 先确认/取消（文件、HEAD、UU、operation、revision 不变）；确认后 operation 清空、横幅消失，但 HEAD 不变、冲突文件仍为 `UU`、磁盘仍是冲突标记
  - GPUI 交互：选中提交面板的 `--allow-empty` 开关可开/关；确认条记录并显示该选项；Cancel 不清除开关；确认后空 Cherry-pick 成功，新提交 parent 和 tree 都等于 main、subject 保留、源分支不变，成功后选择与开关被清空
  - GPUI 交互：冲突编辑器有未保存草稿时点击 Quit 被拒绝，不出现确认条、不改变 operation/revision 且保留草稿
  - 单元测试：`linear_commit_chain_between` 接受任意端点顺序的线性链，拒绝缺项、跨 Merge commit、侧分支端点和兄弟提交
  - GPUI 交互：普通点击较新提交再 Shift 点击较老祖先，验证 selected_commit 为锚点、范围按 oldest→newest 排序并显示区间摘要/按钮、Revert 暂时隐藏；确认条记录区间与 `--allow-empty`，Cancel 保留区间与选择；确认后按序应用两个提交、未选中的第三个提交不进入 main、历史/父链/文件/源分支正确且选择/区间/开关清空
  - GPUI 交互：选中其他本地分支显示 Rebase onto；确认条出现后 Cancel 不改 HEAD/revision，Confirm 后才执行并刷新改写后的当前分支历史
  - GPUI 交互：由外部交互式 rebase 产生的 edit、break、reword 编辑器失败暂停；打开仓库后 `rebase_pause.kind` 分别为 Edit/Break/Reword，横幅对应 `rebase-pause-edit`/`-break`/`-reword` 出现，Skip 按钮不存在（keep-empty 也不存在）；`reword-message-input` 以 Git 准备消息预填，按 End/9 次 Backspace 清空后点击 Continue 得到本地 `invalid_input` 且 HEAD 不变；输入新消息并 Refresh 后同暂停的草案保留，再点击 Apply 后 operation/banner 清空、分支回 feature、log 为 `Reworded in app` 且编辑器和 target 清空。edit/break 点击 Continue 也完成各自 rebase
  - GPUI 交互：在 Rebase 面板选择 Keep 后 Cancel，模式保持 Keep；改选 Stop 并确认后，Stop 的非零 Git 结果使 `error.code=git_command_failed` 且仓库是 detached、无冲突的 Rebase，横幅显示 `rebase-pause-empty-commit` 与 Keep empty 按钮，HEAD 仍等于 main（尚未提交）；点击 **Keep empty & continue** 后 operation/banner 清空、分支回 feature、log 包含空提交且其 tree 等于父 tree、总提交数为 4
  - GPUI 交互：历史行可选择提交并显示 Cherry-pick / Revert；确认 Cherry-pick 后当前分支出现新提交且源分支不变；确认 Revert 后产生 Revert 提交
- `cargo build -p ghd-desktop`：通过，产物为 `target/debug/ghd-desktop.exe`
- 启动 smoke：带真实仓库路径参数启动，窗口自动打开该仓库；进程存活、`Responding=true`、窗口标题为 `Desktop Rust`，stderr 为空
- GPUI 交互测试通过；测试使用模拟平台与真实 Git 仓库，没有启动系统窗口，也不依赖 CUA。尚未做真实桌面进程的鼠标/键盘自动化或人工 IME 验证

## 已知边界（当前切片内接受，必须登记）

- **编辑器范围有限：** 暂无文本选区、Shift+方向键选择、复制/剪切、撤销/重做和鼠标定位光标；Home/End 为整段文本首尾，不是当前行首尾。上述限制同样适用于冲突编辑器。退格与粘贴已有 GPUI 交互测试；真实中文 IME 组合输入尚未验证。可访问性语义和焦点遍历未系统验收。
- **原生壳尚不是发布产品：** 没有原生菜单、快捷键导航、单实例、拖放、文件对话框、图标/安装器、代码签名、自动更新；目前只有普通窗口和 CLI 参数打开仓库。
- 暂存支持文件级、hunk 级与逐行级（可勾选多个 hunk 或增删行一次 Stage/Unstage；hunk/行都按顺序去重后作为单个补丁应用）。hunk 按钮和行复选框只对 `Modified` 文本文件显示并由服务强制校验；不支持 Added/Deleted/Renamed/Copied/TypeChanged、untracked、conflicted、binary 的部分暂存。**Stage**（整文件）仍用当前工作树内容替换该文件索引，可能丢弃同文件已有 partial staged 选择；**Unstage**（整文件）清除该文件全部 staged 条目并保留工作树。**Stage hunk / Stage selected hunks** 只向前应用所选 hunk；**Unstage hunk / Unstage selected hunks** 只反向应用所选 hunk；**Stage selected lines** 只把选中的新增/删除行加入 index（未选删除转上下文、未选新增剔除），**Unstage selected lines** 只从 index 撤回选中的增删行并保留其他 staged 改动。hunk 与行选择互斥；切换文件/diff 侧、Refresh 或写后会清空选择。逐行选择仍受无结尾换行边界限制：若所选子集必须改写未选中的 no-final-newline 行才能应用，会以 `invalid_input` 拒绝（选择配对改动或整个 hunk 可成功）。尚未支持在新路径/重命名/删除文件上的部分暂存；指纹不匹配会拒绝并刷新，不用旧显示选择新内容。
- Discard 仅处理文件级 unstaged 改动；不提供 staged-only 丢弃、rename/copy、冲突文件的 Discard。未跟踪文件是永久删除，没有回收站保证；Conflicted/rename 的入口被隐藏且服务层会拒绝，不能靠 UI 绕过。
- 分支写入仅本地：新建始终基于当前 HEAD 且要求已有首个提交；仅安全删除，不支持 branch rename、强制删除、从任意提交/tag 新建、远端跟踪分支检出。Checkout 是否携带未提交改动由 Git 决定，冲突时作为 Git 错误返回并刷新，不自动重试。
- 操作启动支持普通本地 Merge、把当前分支 Rebase 到另一个本地分支（可选 Rebase 面板的 `--empty=drop|keep|stop`，并附带 `--reapply-cherry-picks`）、对单个非 Merge 提交或加载历史内最多 50 个连续非 Merge first-parent 提交做 Cherry-pick，以及对单个非 Merge 提交做 Revert；仍支持对已在应用外暂停的同类操作 Continue/Abort，以及暂停状态下的 Skip（Rebase 的 edit/reword/break 暂停除外；仅 Rebase/Cherry-pick/Revert）与 Quit（四类操作）。不支持 squash、`--no-commit`、任意 OID 列表、跨 Merge 或带缺口的 Cherry-pick、多提交 Revert 区间、Rebase 到任意提交/tag、选择 Merge 提交的 mainline parent、Git 配置驱动的 autostash/autosquash、单独暴露的 `--keep-redundant-commits`、在应用内启动交互式 rebase 或 todo 编辑器；编辑非冲突文件仍需 Git CLI/外部编辑器，但外部启动的 edit/reword/break 暂停可识别并 Continue/Abort。reword 暂停的消息可在横幅编辑，**Apply message & continue** 使用 `--amend --only` 保留 tree/author，且不改动已 staged 内容；`--allow-empty` 只作为 Cherry-pick 启动选项，且只保留本来为空的提交，不强制解决后变空的提交；Rebase 冲突解决后 index 等于 HEAD 的提交由 EmptyCommit 暂停处理（Continue/Skip 丢弃，Keep 显式保留）。
- 冲突查看与处理：显示选中路径可取得的 base/ours/theirs stage 内容以及 `git diff --cc` combined diff（原始父列前缀/hunk 头），缺失/二进制/无 combined diff 有说明；Take ours/theirs 只在确认后用 `git checkout --ours/--theirs` 把现有 stage 写入工作树，会覆盖该文件当前未解决编辑，但索引保持 unmerged，仍需 Mark resolved。文本冲突可用 CONFLICT EDITOR 编辑：Save changes 需确认且只写工作树，Discard draft 只重置草稿；保存校验 revision、stage 存在和载入文本基线，外部内容修改会返回 `stale_state` 并保留草稿供显式重试。未保存草稿时 Refresh、打开其他仓库、切换文件/diff side、Take side、Abort 和其他仓库写入都会被拒绝。二进制或非 UTF-8 工作树不提供文本编辑器；缺失工作树可从空编辑器创建。不能选择 base 或缺失 stage（modify/delete 缺失侧不提供按钮且服务拒绝）；rename/rename 等跨路径冲突只展示当前路径的 stage。冲突标记警告是对 `<<<<<<<`/`=======`/`>>>>>>>`/`|||||||` 行首标记的启发式提示，可误报或漏报（也可被 Git 的 conflict-marker style 自定义），不阻断 Mark resolved。Mark resolved 只把当前工作树内容 `git add`，不校验是否已移除冲突标记；冲突需编辑或 Take side 后刷新并显式标记。Continue 在还有冲突文件时无论按钮点击还是服务调用都会拒绝；Abort 需要二次确认且不会自动重放。若序列的下一次提交再次冲突，Continue 返回 Git 错误并刷新到新冲突状态，不会回滚已完成的步骤。
- 写操作通过 Git common dir 串行化；读操作不持有共享锁。外部 Git 工具的写入不会提前阻止，但下一次写会通过 fresh status 检测并返回 `stale_state`。冲突文件的工作树内容变化通常不改变 `git status`，所以冲突编辑保存额外比较载入时的文本基线；通用 `run_write` 以及其他草稿相关入口拒绝未保存草稿不会写盘。
- 操作期间分支写入、新操作启动、普通 Commit 被拒绝；Stage/Unstage 仍可用（用于解决冲突），Mark resolved 只暂存。Continue/Abort/Skip/Quit 以当前 Git 状态为准；`continue_merge`/`abort_merge` 仍只允许 Merge，通用 `continue_operation`/`abort_operation`/`skip_operation`/`quit_operation` 按实际状态分派。Skip 仅适用于 Rebase/Cherry-pick/Revert 并可能丢弃冲突编辑；Rebase 的 edit/reword/break 暂停会隐藏并由服务拒绝 Skip（Git 的 `--skip` 在此不会丢弃当前提交，应该用 Continue 或 Abort）。Quit 清除 Git 操作状态但保留 index/worktree（可能仍有冲突），Rebase Quit 后 HEAD 保持 detached 且不恢复原分支，应用随后不再提供 Continue/Abort，需要 Git CLI 恢复或完成。Rebase 不启用 autostash；Git 因本地改动拒绝启动时作为普通 Git 错误返回和刷新，不自动重试。`--empty=stop` 的 empty-commit 暂停以 Git 非零退出返回，作为错误显示并刷新到干净暂停；只有该暂停（或解决后 index 等于 HEAD 的暂停）可调用 `keep_empty_rebase_commit`，它不复用普通 Commit 路径。Reword 暂停的 **Apply message & continue** 独立走 `reword_paused_commit`（trim 后非空、仅 Reword、无冲突；成功后继续，失败刷新），不调用普通 Commit，也不把 staged 内容并入 reword 提交。
- 提交前会拒绝冲突/空消息/无暂存；提交后的 hooks 失败作为 Git 错误返回，没有专门的 hook UI 或恢复流程。
- 提交身份沿用 Git 配置，尚未接入账号管理的提交身份/co-author 编辑与凭据认证。
- 仓库注册表只在内存；SQLite 持久化、迁移和窗口重启恢复属于 M2。
- 仓库根路径暂按 UTF-8 解析；展示路径为 lossy 字符串，核心 `GitPath` 已保留字节。
- 未跟踪文件没有 diff 预览；文本冲突文件展示 stage 内容、combined diff 与标记提示，可在 CONFLICT EDITOR 内编辑，并可用现有 ours/theirs stage 执行 Take side；二进制/非 UTF-8 工作树仅可查看 stage 和 combined diff（如可用），不可在应用内编辑。
- 未实现 submodule 状态细分、ignored 选项、远程同步和 GitHub 产品面。
- 当前只用系统 Git CLI；`gix` 尚未接入。GPUI 视图是原生原型，不是旧 React 的完整迁移 UI。
- 应用名/身份为开发占位，发布前必须另立 ADR。

## 下一步（按顺序）

1. 做真实可见桌面验证：人工运行并验证真实中文 IME、窗口焦点与剪贴板；GPUI 交互测试已覆盖焦点切换和 CRLF 多行粘贴，但仍只用模拟平台。
2. 核对 Windows/macOS CI 的 `gpui/test-support` 测试结果：`.github/workflows/rust.yml` 已配置两个平台的 fmt/clippy/test/build；本机 Windows 通过，macOS 结果需以 CI run 为准。
3. 完善编辑器交互（选区/复制剪切/撤销、按行 Home/End、鼠标定位光标）与可访问性，再考虑系统的原生菜单/文件对话框。
4. 继续操作体验：在现有文件级/多 hunk/逐行批量暂存、冲突编辑、操作启动、Rebase 暂停边界与 `--empty` 模式、reword 消息编辑、Cherry-pick 区间和 Take ours/theirs 等基础上，评估交互式 rebase todo 编辑器、逐行选择的更细交互（范围/反向选择与 no-newline 边界预提示），以及 hooks 拒绝、并发请求；Discard 的下一步仍是更深恢复语义（回收站、staged-only/rename），而不是扩大其自动重试。
5. 把 SQLite 仓库注册表和偏好接上，替换内存记录，同时保持 `expected_revision` 语义。
6. 之后进入身份/同步、PR/issue/check 和发布能力；不要在真实桌面验证缺口未解决前扩大写入功能面。
