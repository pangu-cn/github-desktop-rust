# ADR-0002：使用 GPUI 原生桌面 GUI，移除 Tauri/WebView

- 状态：Accepted
- 日期：2026-12-28
- 决策者：项目发起人
- 取代：[ADR-0001](./0001-tauri-only-rust-business.md) 中关于 Tauri 2、React/TypeScript 展示层和系统 WebView 的部分

## 背景

ADR-0001 选择了 Tauri 2：Rust 负责业务层，系统 WebView 承载 React/TypeScript
展示层。该路线已实现仓库打开、状态、分支、历史、diff，以及文件级 stage/unstage、
commit/amend，并建立了锁、revision 和真实 Git 集成测试。

项目发起随后明确要求：**舍弃 WebView GUI，改用 GPUI**。同时原本暂留的
HTML/CSS/JS 页面仍是原型层，继续维护 Tauri 命令、Node 工具链和系统 WebView
只会让当前交付链更复杂。业务层不依赖 UI 工具包，因此这次切换可以只替换桌面壳。

## 决策

1. **桌面 GUI 使用 GPUI 0.3。** `apps/desktop` 是一个直接产出 `ghd-desktop.exe` 的
   Rust 二进制，依赖 `gpui` 与 `gpui_platform`，所有布局、交互、焦点、文本编辑和
   状态展示都由 Rust 构建元素树。
2. **移除 Tauri、系统 WebView 和 Web 前端交付链。** 删除 `src-tauri`、Tauri
   CLI/config/capabilities、`dist` 下的 HTML/CSS/JS、`package.json`、
   `package-lock.json`、`node_modules` 以及 `tauri`/`tauri-build` Cargo 依赖。
   CI 不再安装 npm 包或运行 Tauri 构建。
3. **移除 WebView 专用绑定产物。** `ts-rs` 生成的 TypeScript 绑定不再有消费者；
   删除依赖、生成测试和 `crates/contracts/bindings`，避免留下误导性的 Web 契约。
   `ghd-contracts` 保留为 Rust 的 serde camelCase 视图模型边界。
4. **业务层和 Git 写路径原样复用。** GPUI 视图只调用 `RepositoryService`。写前校验、
   `RepositoryCoordinator` 的 Git common-dir 写锁、`RepositoryView.revision` 乐观
   并发 token、fresh status 漂移检测，以及失败后不自动重放，都保持在 application /
   infra 层，不在视图里重复实现。
5. **UI 线程与 Git 工作隔离。** 应用持有专用的 Tokio multi-thread runtime 执行异步
   Git 用例；GPUI 任务等待结果后通过 `Entity::update` 更新视图状态。读请求使用
   generation 计数器丢弃过期响应。写失败后只刷新真实仓库快照并保留错误提示，用户
   决定是否重试。
6. **文本输入使用 GPUI 的平台输入桥。** 基于 GPUI 0.3 示例中的 `Editor`
   （Apache-2.0，文件内保留来源说明）适配：文本框拥有焦点、光标、Unicode
   字素级删除/移动、剪贴板粘贴和平台 `EntityInputHandler`（IME）桥；仓库路径为
   单行，提交信息可多行，Enter 在路径框执行打开、在提交信息框插入换行。
7. **原生应用仍以 Rust 工作区方式构建。** CI 在 Windows 和 macOS 运行 format、
   clippy、全量测试与 `cargo build -p ghd-desktop`。Windows 需要标准 MSVC 工具链和
   Windows SDK；不再需要 Node、npm、Tauri CLI 或 WebView runtime。

## 结果

- 桌面运行链中不再包含 WebView、Tauri、Electron、Node、HTML/CSS/JS 或 TypeScript。
- GPUI 与图形/字体相关依赖使首次编译产物和编译时间明显大于原 Tauri 原型；这是
  原生 GPU 渲染工具链的代价。
- 目前没有安装器、打包/签名、自动更新、原生菜单、单实例、文件对话框等发布能力；
  它们需要另行按 GPUI/平台 API 设计，ADR-0001 中的 Tauri 插件选型不再适用。
- 文本编辑当前支持焦点、光标、插入、删除、Home/End/方向键、粘贴与 IME 输入桥，
  尚未实现文本选区、Shift+方向键选择、剪切/复制、撤销/重做和鼠标定位光标。
- 仓库路径、提交信息等输入的可访问性语义和全键盘焦点遍历尚未系统验收。
- 导航类改动不改变 ADR-0001 仍有效的业务原则：不交付 Electron、业务层全 Rust、
  首版用 Git CLI 执行写入。

## 验证与后续

本 ADR 落地时的验证证据：

- `cargo fmt --all -- --check` 通过
- `cargo clippy --workspace --all-targets -- -D warnings` 通过
- `cargo test --workspace` 通过（含真实 Git 仓库的写路径和编辑器字素/单行单元测试）
- `cargo build -p ghd-desktop` 成功链接为 `target/debug/ghd-desktop.exe`
- 使用真实仓库路径作为启动参数时自动打开该仓库；进程存活、窗口标题为
  `Desktop Rust`、`Responding=true`
- 应用 stderr 为空

后续进展（2026-12-31）：已增加 38 个 GPUI `VisualTestContext` 交互测试与真实
临时 Git 仓库，覆盖路径输入/Enter、退格与剪贴板粘贴、分支/历史、staged/unstaged
diff 切换、Stage/Unstage、多行提交、amend、过期提交刷新且不自动重放、禁用按钮
守卫、空消息本地校验、Discard 的确认/取消、staged 内容保留和未跟踪文件删除，
本地分支创建/切换/安全删除，以及 Merge 冲突的 Mark resolved、Continue 与
Abort 取消/确认流程，还有 Rebase 两处冲突的连续 Continue、Abort 确认、Cherry-pick
与 Revert 的冲突 Continue、操作进行中普通 Commit 点击为空操作、三个输入框的焦点
切换与多行剪贴板提交、冲突文件的 base/ours/theirs stage 面板、标记警告、
Stages/Combined diff 切换、Take ours/theirs 确认（工作树替换但仍需 Mark resolved），
应用内冲突编辑器（草稿、刷新/侧选择守卫、Save changes 确认/取消、Discard draft、
保存后仍为 unmerged）、外部修改导致 `stale_state` 时保留草稿并显式重试、二进制
工作树不进入文本编辑器，以及从分支面板确认启动 Rebase onto、从历史选择提交后
确认 Cherry-pick / Revert，暂停操作的 Skip/Quit 内联确认（含 Merge 无 Skip、
取消不写入、Quit 保留冲突与 index/worktree），以及 Cherry-pick 启动面板的
`--allow-empty` 开关与初始空提交确认流程。
新增历史提交的 Shift 点击区间选择、oldest→newest 排序/高亮与确认，服务层与
Git CLI 对待 pick OID 列表的连续 parent 链校验，以及区间遇冲突后沿用已有
Skip/Continue/Quit/Abort 和初始空提交 `--allow-empty` 流程。
新增 Rebase 启动时的 `--empty=drop|keep|stop` 选择和确认、`--reapply-cherry-picks`
处理，冲突/edit/reword/break/empty/other 暂停分类与横幅说明；edit/reword/break
暂停隐藏并由服务拒绝 Skip，empty 暂停提供 **Keep empty & continue**（复用停止
提交的 message 与 author 后继续）。真实仓库测试覆盖外部交互式 rebase 暂停、
三种 empty 模式、Stop 停点 Keep/Continue/Skip 与解决冲突后变空；GPUI 测试覆盖
模式选择、Stop–Keep 完整流程和三种交互式暂停的横幅/Continue。
新增应用内 reword 暂停消息编辑器：暂停的完整 `message` 播种编辑器，空消息在本地
拒绝，同一暂停的 Refresh 保留草案，**Apply message & continue** 通过
`git commit --amend --only` 只替换提交消息（保留 tree 与作者）后继续；真实仓库
测试覆盖多段消息、作者/作者日期与 tree 保留、失败/完成后的守卫，GPUI 测试覆盖
预填、清空本地校验、刷新保留草案及应用后的清理。
新增单 hunk 级 Stage/Unstage：Modified 文本文件的 Unstaged/Staged diff 每个 hunk
头提供 Stage hunk / Unstage hunk，服务以 fresh diff 的确定性 fingerprint、hunk
索引界、side 与文件类型校验，Git CLI 从原始 `git diff` 提取仅一个 hunk 的 patch
后执行 `git apply --cached [--reverse]`，保留 CRLF 与无结尾换行字节；真实仓库
测试覆盖完整 stage/unstage 流程、stale diff/索引/类型拒绝，GPUI 测试覆盖按钮、
diff 自动切面和部分 staged 状态。
新增多 hunk 选择与批量 Stage/Unstage：hunk 头提供 Select/Selected 切换，固定批量
条显示选中数、Clear selection 与 Stage/Unstage selected hunks (N)，选中 hunk 在
一次服务调用中排序去重为单个补丁（无逐 hunk 位置漂移）；切换文件、diff side、
Refresh 或写后重载时清空选择。真实仓库测试覆盖混合越界/空批次拒绝、乱序重复索引、
部分 staged/unstaged、旧指纹拒绝与 worktree 字节不变；GPUI 测试覆盖切换/清除、
跨侧选择清理、刷新清理、批量应用和按钮消失。
新增逐行选择与批量 Stage/Unstage：Modified 文本文件的每条新增/删除行提供复选框，
行选择与 hunk 选择互斥，固定批量条显示选中数与 Stage/Unstage selected lines (N)；
服务校验 fingerprint、hunk/line 界、仅增删行及 no-newline 边界，Git CLI 用
`extract_lines_patch` 重算 hunk count/start，构造单向部分补丁（取消暂存时构造从
当前 index 回退选中行的正向补丁），一次性 `git apply --cached -`，保留 CRLF 与
`\ No newline at end of file` 原字节。真实仓库测试覆盖乱序重复选择、部分增删行
保留、取消暂存对称路径、旧指纹/越界/Context/二进制/added 拒绝、CRLF 字节保留、
完整替换 hunk 双向行选择及 no-newline 边界拒绝；GPUI 测试覆盖行与 hunk 互斥、
清除、Refresh 和 diff side 切换清理、跨 hunk 批量 stage/unstage 与 worktree 不变。
新增应用内交互式 rebase todo 编辑器：从 Branches 面板的 **Edit todo...** 打开，
读取 `target..HEAD` 最旧→最新最多 50 条线性提交；每行可循环
Pick/Reword/Edit/Squash/Fixup/Drop 并用 Up/Down 重排，Cancel 不发 Git，Start 重新校验
OID 集合、线性历史和 Fixup/Squash 前置条件后，经 `GIT_SEQUENCE_EDITOR` 注入临时
`action oid` 计划执行 `git rebase --interactive --reapply-cherry-picks --empty=...`。
Reword 与 Squash 暂停复用同一消息编辑草稿：Reword 用 `--amend --only` 只改消息，
Squash 用 `git commit --amend --cleanup=strip --file -` 把 staged 的结果和编辑后的
组合消息并入上一提交并保留第一提交作者，连续 squash 由 Git 分组为一次暂停；
Continue/Skip/Keep 依据剩余 todo 继续暂停在 Reword 或 Squash；
merge/非线性/>50/OID 缺失或重复/首条 Fixup 或 Squash 被拒。真实仓库测试覆盖计划与
非法计划、重排+Drop、Fixup、Reword→Edit→Reword、Squash 分隔组/连续组与冲突解决后
的消息暂停、empty Keep/Stop；GPUI 测试覆盖编辑器打开/取消、动作循环含 Squash、
本地校验、重排、启动、Reword/Edit 暂停链与 Squash 消息编辑完成。
`cargo test --workspace` 共 148 个测试通过（38 个 GPUI、infra 单元 23 个、真实仓库集成 69 个），fmt/clippy 通过。测试使用 GPUI 模拟
平台，不启动系统窗口；真实桌面进程的交互自动化与真实中文 IME 组合输入仍未验证。

尚未完成：

- 真实桌面进程（非模拟平台）的交互自动化与真实 IME 输入验证
- 可选文本选区、复制/剪切、撤销/重做等完整编辑器能力
- todo 编辑器的 break/exec/label/reset 等更多指令与自定义 fixup 消息
- 逐行选择的范围/反向选择与 no-newline 边界预提示
- 任何发布打包与系统集成
