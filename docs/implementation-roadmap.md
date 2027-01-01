# Rust 化实施推进计划（可执行版）

> 规划日期：2026-12-28
>
> 上游基线：[`desktop/desktop` c946f77](https://github.com/desktop/desktop/commit/c946f77afcd5a98804cf5ec18c713b106da5f3f7)（2026-12-23）
>
> 配套方案：[总迁移方案](./rust-migration-plan.md)、[业务层全 Rust 重构方案](./rust-business-layer.md)、[Electron 功能 → Rust/Tauri 接管清单](./electron-to-rust-shell-map.md)

> **架构修订（2026-12-28）：** 当前已实现的是原生 Rust/GPUI 桌面壳，见
> [ADR-0002](./adr/0002-gpui-native-desktop.md)。本计划中的 Tauri 壳、WebView 兼容性、
> React/TypeScript 展示层、Tauri 插件以及相关周期和发布假设属于 Tauri 时期的规划，
> 不再代表当前路线；排期和 M0–M6 中依赖这些假设的门禁需要按 GPUI 重新评估。
> 当前进度和已完成切片以 [实施进度](./implementation-progress.md) 为准。

## 0. 计划前提

**目标：** Tauri-only、业务层全部 Rust；React/TypeScript 只暂时作为 Tauri 系统 WebView 中的 UI；不保留 Electron、Node 业务 sidecar 或 NAPI 桥。Git 首版仍由 Git CLI 执行写入，`gix` 只做通过差分验证的只读快路径。

**排期假设：**

- 3 名全职工程师，另有产品负责人和测试/QA 至少各 0.5 人投入；没有独立 QA 时，由工程师轮值承担门禁，不能省略验证。
- Windows 和 macOS 的真实设备/CI 均可用；目标平台以这两个为一等公民。
- 双周迭代，W1 为项目启动后的第一个完整周；不按自然日期绑定发布，避免假期和招聘影响造成假精确。
- 基准计划约 **58 周到达 RC**，W59–W68 做 beta 稳定与 4–8 周缓冲，最晚约 68 周 GA；与 33–59 人月的量级估算一致。
- 若只有 2 人，按 22–30 个月准备；只有 1 人则先砍范围（只做本地 Git 客户端）并延长到 3 年以上，不能按本表的基准周数承诺。
- 第一版不含 Copilot 类功能、原生 Rust UI 重写。Linux 不作为首发阻塞项。

**每个工作项的完成定义（DoD）：**

1. 业务状态、判定、校验、编排、重试和恢复动作在 Rust；TypeScript 只做展示与交互。
2. 命令/事件/ViewModel 有明确契约，类型由 Rust 生成；无重复校验和 `any` 穿透。
3. 有 fake ports 的用例测试；涉及真实 Git/网络/存储的适配器有集成测试；用户流程有 Windows/macOS 验证。
4. 覆盖加载、空、错误、过期状态、取消/重启和权限失败；写操作不能自动重放。
5. 没有把 Electron、Node 内建、旧 API/Git/store 引入新 Tauri 构建；日志中没有 token/凭据。
6. 对应等价矩阵、ADR、已知差异和后续任务已更新。

---

## 1. 关键里程碑与闸门

| 里程碑 | 目标周 | 包含范围 | 必须通过的闸门 |
| --- | ---: | --- | --- |
| M0 基线与治理 | W2 | 固定上游提交、Tier 0 等价矩阵、ADR、oracle 录制规范、初始 fixture、Windows/macOS CI 与 Tauri 空构建 | 每个 Tier 0 流程有 owner、对照样本和测试数据；Tauri 空应用在两平台可构建/启动；新应用不含 Electron；应用身份、OAuth 和发布身份方案已确认 |
| M1 可行走骨架 | W12 | Tauri 基础壳、Rust domain/application/contracts/infra、仓库打开/status/diff 只读切片、暂存/commit 垂直路径、基本锁和错误模型 | “打开仓库 → status/diff → 选文件 → 提交”在 Tauri 内端到端可演示；只读 oracle 对照通过；写操作读回验证通过；新构建没有 Node 业务依赖；经评审决定是否继续全量迁移 |
| M2 本地 Git Alpha | W24 | workspace、历史/分支、checkout/tag/stash/discard/amend、SQLite 仓库注册与偏好、错误/空态/重启恢复；Tauri 菜单/单实例/深链/对话框基础能力 | 本地 Tier 0 流程通过；旧 TS 本地业务路径已删；无锁残留/崩溃恢复测试；内部 dogfood 可用；只出现有据可查的偏差 |
| M3 账号与同步 Alpha | W36 | 账号/OAuth/token 轮换、keychain、多账号 endpoint 与仓库绑定、Git credential/askpass、clone/fetch/pull/push、进度/取消/非快进/认证失败 | 多账号隔离与撤销/重新登录通过；私有 HTTPS/SSH、GHE、代理/CA 基本场景通过；凭据不在日志/argv；远程流程有 golden/E2E |
| M4 功能完整候选 | W48 | merge/rebase/cherry-pick/revert/squash/undo/冲突、worktree/submodule/LFS；GitHub 仓库元数据、PR/issue/check/通知、缓存/限流/分页；设置/编辑器/外部 shell 等剩余业务 | 所有 Tier 0 业务用例由 Rust 拥有；前端无 API 客户端/Git/DB/凭据访问；高风险操作可恢复；缓存账号隔离通过；`gix` 是否启用的逐项结论有性能/差分数据 |
| M5 发布候选（RC） | W58 | 安装器、自动更新/回滚、签名/公证、CLI PATH/快捷方式、旧数据迁移、通知 action、认证图片、代理/PAC/CA、安全/性能/可访问性收尾 | 两平台全新安装、升级、回滚、卸载、迁移通过；新版本可自我更新；无 Electron 依赖；安全/性能门槛通过；产品负责人签收 Tier 0 清单 |
| M6 GA 与稳定 | W59–W68 | 4–8 周缓冲：外部/内部 beta、崩溃/锁/数据问题修复、文档、支持与回滚预案 | beta 无阻断级缺陷；已知差异已文档化/接受；发布与回滚演练完成；决定正式 GA 或缩范围继续 beta |

**不通过闸门的处理：** 停下新功能，缩回上一稳定切片或调整范围，写决策记录；不要用“先保留 Electron”规避闸门，也不要把失败的切片拼成大的未来版本。

---

## 2. 工作流与角色

工作流贯穿阶段，不是阶段结束后才开工：

| 工作流 | 主责角色 | 范围 | 最早产出 |
| --- | --- | --- | --- |
| SH：Tauri 壳与平台 | 桌面平台工程师 | 窗口/菜单/单实例/深链/对话框/通知/更新器/安装器/CLI PATH/系统集成/安全能力 | W3 起 Tauri 基础壳；W8 前完成关键平台 spike |
| GIT：Git 与并发核心 | Git/系统工程师 | Git CLI adapter、解析器、RepositoryCoordinator、hooks/credential/LFS/submodule/worktree、`gix` 只读实验 | W3 起仓库发现/status；W8 前提交用例 |
| APP：领域与应用层 | 业务架构工程师 | domain、application、ports、contracts、ViewModel、状态机、持久化抽象、错误/恢复策略 | W2 起领域/契约；W8 前 commit 用例 |
| ID/F：账号与 GitHub | 业务/后端工程师 | OAuth/账号/分配、GitHub REST/GraphQL、PR/issue/check/通知、缓存/限流/重试、旧数据导入 | M1 后并行做 API 模型；M2 起账号；M3 同步 |
| UI：展示层迁移 | 前端工程师/全员轮值 | 从旧 React 展示组件拆出纯展示组件，改接生成命令，Tauri WebView 兼容、键盘与可访问性 | W3 起只读视图；每切片同步推进 |
| QA/REL：质量与发布 | QA + 发布负责人 | 等价矩阵、oracle、fixture、故障注入、E2E、安全/性能、签名/更新、迁移演练 | W1 起 oracle/CI；不晚于 W6 建发布 spike |

**协作规则：**

- 每项工作有唯一 owner；跨工作流接口先改 contracts/ADR，再改实现。
- 每个 Sprint 最多一个“必须完成”的主切片，其余是支撑任务；风险 spike 不超过 2 天/项，超时用数据决策。
- 每周五演示可运行结果；每两周更新等价矩阵、风险和下一次闸门预测，不用“已完成代码行数”衡量进度。
- 先做真实用户动作的垂直切片，再做横向铺开；未通过出口条件的切片不算完成。

---

## 3. 前 12 周：6 个 Sprint 的执行清单

> W8 目标对应原 8 周切片：提交路径可运行；W12 是经过门禁、可内部演示的 M1，不是公开发布版。

### Sprint 0（W1–W2）：基线、身份与可构建的 Tauri

**目标：** 把“做什么算等价”和“新应用能跑”同时落实。

- [ ] 固定上游基线 `c946f77`；标出本轮不合入的上游变更规则（迁移期只 cherry-pick 安全修复）。
- [ ] 写 ADR-001：Tauri-only、不做 Electron sidecar、业务全 Rust、UI 暂留 TS/React、Copilot/原生 UI 非范围。
- [ ] Tier 0 流程清单：仓库/状态/提交、分支/历史、身份/同步、高风险操作、GitHub 产品面、安装/升级/迁移。每项有 owner 和验收数据。
- [ ] 记录旧 Electron 行为：菜单/快捷键/窗口、单实例/CLI/深链/OAuth、通知、对话框、外链编辑器、自动更新；建立 oracle 录制脚本/样例目录。
- [ ] 建 `crates/domain`、`application`、`contracts`、`infra` 与 `apps/desktop` 空骨架；锁定 Rust/Node 工具版本；CI 跑格式、lint、测试和 Windows/macOS Tauri 构建。
- [ ] 确定新应用名、bundle ID、协议、CLI 名、OAuth 应用、更新源、签名/公证归属；做商标/许可证清单。
- [ ] 建风险清单和决策日志；确认试用 Tauri 的系统 WebView、权限/capabilities 与 CSP 基线。

**退出条件：** Tier 0 矩阵有 owner；ADR 通过；旧 oracle 能产出可比较样本；两平台 Tauri 空窗口可启动；新构建不依赖 Electron/Node 业务模块；CI 可重复。

### Sprint 1（W3–W4）：最小业务骨架和只读入口

**目标：** Tauri 内的 Rust 组件第一次返回真实仓库数据。

- [ ] `contracts` v0：RepositoryView、仓库状态、branch/upstream/ahead-behind、文件变更列表、错误码/可恢复动作；由 Rust 生成 TS 类型。
- [ ] domain 值对象与不变量：RepositoryId、WorktreeId、RefName、Oid、路径类型；纯单元测试。
- [ ] `GitCliEngine` v0：结构化参数、环境清理/注入、超时、退出码/错误分类；实现仓库发现和只读 `status --porcelain=2 -z --branch` 解析。
- [ ] `Application::GetRepositoryView` 用例；并发只读、无写操作；fake ports 测试。
- [ ] Tauri `RepositoryView` 只读页面：只搬旧纯展示组件/样式，不搬 Node 导入、旧 API 客户端或 store 规则。
- [ ] Tauri 基础壳：窗口、错误边界、`tracing`/日志脱敏、capabilities/CSP、一个命令往返和事件通道。

**退出条件：** 两平台能打开测试仓库并显示真实 status；读数与旧 oracle 一致；生成类型生效；TS 不自行推导业务状态；应用包内不含 Node 业务模块。

### Sprint 2（W5–W6）：把只读切片做深

**目标：** 证明解析、路径、平台和 WebView 不只是 demo 能跑。

- [ ] refs/log/commit 元数据、diff（hunk、行类型、binary、rename/copy 标记、路径编码）；大 diff 分页/上限。
- [ ] fixture 语料首批：非 UTF-8/Unicode 路径、CRLF、无末尾换行、untracked/ignored、rename、binary、worktree、submodule、大仓库；解析器属性测试/快照。
- [ ] 旧 oracle 与新系统的**只读**差分批量跑通；记录差异、归一化规则和已知不可避免差异（必须由产品接受）。
- [ ] Tauri 菜单（至少打开/刷新/开发用命令）、文件对话框、单实例/深链的参数入口 smoke；capabilities 最小化。
- [ ] 只读性能基线：首次仓库状态、切换仓库、大 diff、冷启动；输出对比报告；`gix` 仅作为 benchmark 实验，不改变默认路径。
- [ ] 开始 `RepositoryCoordinator` 的路径重叠模型与测试（暂不接真实写命令）。

**退出条件：** 核心只读语料和两平台 E2E 通过；差异清零或有书面接受；菜单/对话框/单实例/深链基本入口可调用；性能无明显退化；写路径仍被门禁挡住。

### Sprint 3（W7–W8）：提交垂直路径

**目标：** 以一条真实写链验证业务层、锁、Git 和 UI 的边界。

- [ ] `CommitChanges` 用例：`expected_revision`、文件/行选择、提交身份、信息校验、可提交动作判断；不把多步逻辑交给前端。
- [ ] `GitCliEngine` 的类型化写操作：选择暂存、commit、读回状态；保留 hooks 与 stderr/退出码信息。
- [ ] RepositoryCoordinator 接入真实写许可：按 Git common dir/worktree 重叠加锁；只读快照与写锁的顺序、超时和取消语义。
- [ ] 提交失败模型：stale_state、hook_rejected、锁冲突、身份错误、未知结果；写结果未知时刷新状态、不自动重放。
- [ ] Tauri 提交 UI：纯展示组件 + 本地输入缓冲 + 防抖保存；可提交/不可提交状态来自 Rust；提交成功后刷新快照。
- [ ] 真实临时仓库集成测试、fake ports 工作流测试、Windows/macOS E2E；启动故障注入的第一批用例。

**退出条件：** Tauri 内本地仓库能走通“打开 → 看 status/diff → 选文件 → 提交”；每次提交读回 HEAD/index/工作树正确；失败/未知结果不产生重复提交；TS 中无第二套提交规则；仍未切换任何远程操作。

### Sprint 4（W9–W10）：把提交切片做硬

**目标：** 把“能提交”变成“失败、并发和平台差异下也可信”。

- [ ] 补齐并发写/读许可、超时、取消、重启、锁文件、只读目录/磁盘满/权限拒绝的测试与恢复路径。
- [ ] 持久化：仓库注册表/别名/当前仓库/部分偏好迁到 SQLite；schema 版本/迁移/备份；缓存可重建；凭据不入库。
- [ ] 旧 UI 只保留兼容填充器；该切片对应的旧 TS 写路径和 Node 导入删除，CI 依赖边界规则生效。
- [ ] 平台 spike：自定义标题栏、菜单状态、拖放、剪贴板、通知权限、认证图片/custom protocol 的最小实验；记录 Tauri/WebView 的真实差异。
- [ ] 发布 spike：Tauri 安装器、代码签名/公证、更新器签名和自更新空壳；确认新身份安装/升级/卸载路径可行。
- [ ] 为下一阶段确认 `Identity` 和 `Sync` 的端口/错误/事件契约；不提前写临时 TS 实现。

**退出条件：** 写切片故障测试通过；SQLite 重启后状态正确；两平台安装包可安装/启动/卸载；更新空壳能验证签名；高风险平台项有结论，不能拖到 M5 才暴露。

### Sprint 5（W11–W12）：M1 门禁和范围复核

**目标：** 把可行走骨架冻结成下一阶段的稳定基线。

- [ ] 完成并演示“打开仓库 → status/diff → 选文件 → 提交”的 Tauri 端到端切片；给可重复运行的演示脚本。
- [ ] 跑完整 Tier 0 中已承诺部分的 oracle/集成/E2E 报告；记录未完成清单和下一阶段估算。
- [ ] 删掉该切片的旧 Electron/TS 业务路径和过时 fixture；确认新构建无 `electron`、`fs`、`child_process`、旧 `lib/api`、旧 stores 的业务导入。
- [ ] 做一次 1 天“无 Electron”走查：新机器仅安装 Tauri 应用，能否完成首个流程；结果是/否写入门禁报告。
- [ ] Gate Review：对照 M1 门槛逐项签字；决定继续、缩范围或调整基准计划；重估下 8 周任务，不沿用过期估算。

**退出条件：** M1 表内所有硬门槛通过；团队对下一阶段范围/人月有新估算；没有“以后在 Electron 里补”的退路；ADR/路线图/风险清单更新完毕。

---

## 4. 后续阶段的交付物与顺序（W13–W68）

### M2（W13–W24）：本地 Git Alpha

- **GIT/APP：** 分支创建/切换/重命名/删除、tag、stash、discard、amend、历史和 compare；暂存选择边界（部分行/文件）与敏感命令安全规则。
- **DATA：** 仓库注册、别名、路径移动/缺失、偏好、迁移入口；SQLite 多版本迁移和备份。
- **UI：** 用 generated commands 替换本地只读/写视图；Tauri 菜单快捷键和窗口状态；将旧 TS 对等实现逐块删除。
- **QA：** 本地 Git fixture 全量矩阵、重启/锁/并发故障注入、两平台 E2E；内部 dogfood 反馈回收。
- **发布预先工作：** 菜单、单实例、深链、对话框、通知权限、CLI 参数入口从 smoke 升为验收项。

**出口：** 本地 Git Tier 0 流程完整；旧 TS 本地业务逻辑删除；M2 内部 dogfood 版本可日常使用本地仓库。

### M3（W25–W36）：账号与同步 Alpha

> **GPUI 路线与认证暂缓（2027-01-01）：** 本节仍是带 Tauri 时期前提的历史计划；当前进度和已确认的认证与签名边界见[实施进度](./implementation-progress.md)的“认证与提交签名计划（尚未实施）”。浏览器 OAuth/GitHub App 授权在应用注册就绪前暂缓；SSH 认证、本机生成密钥与可选 SSH 提交签名不依赖该注册，可另行推进。本节不是当前已排期或已实施的承诺。

- **身份：** 新 OAuth 应用、系统浏览器授权、token 轮换/失效、keychain、多账号同 endpoint、仓库分配、Git credential/askpass trampoline、身份校验。
- **同步：** clone/fetch/pull/push、进度/取消/超时、非快进、权限/认证失败、远端跟踪分支、分支/标签 push 选择；Git CLI 仍执行网络写操作。
- **平台：** 代理/PAC/CA/企业证书、SSH 代理/配置兼容、GitHub Enterprise 登录；不把 token 放入 URL/argv/日志。
- **GitHub 基础：** 仓库元数据、权限、默认分支、账号作用域缓存；PR/issue/check/通知的产品逻辑可按 M1 后确认的契约并行。

**出口：** 私有 HTTPS 与 SSH 克隆/同步、多账号隔离、水合/失效/重新登录通过；凭据安全检查通过；M3 内部版本可做真实远程协作。

### M4（W37–W48）：高风险操作与 GitHub 功能完整

- **高风险 Git：** merge/rebase/cherry-pick/revert/squash/undo、冲突状态机、手动解决/continue/abort、worktree、submodule、LFS、嵌套仓库。
- **GitHub 产品面：** PR/issue/check 的列表/详情/缓存/分页/限流/重试、通知及跳转、账号级缓存隔离/失效；受控的已认证图片/头像 custom protocol。
- **gix：** 仅对通过差分测试且测得收益的只读操作启用；按仓库能力/操作类型 kill switch，不能取代 CLI 写路径。
- **UI/体验：** 空态/错误/重试/冲突引导、键盘可访问性、大列表/diff 虚拟化；完成旧 UI 兼容适配器清理。

**出口：** Tier 0 全业务用例归 Rust；高风险操作均可恢复；GitHub 账号隔离/缓存失效通过；前端无 API/Git/DB/凭据访问。

### M5（W49–W58）：发布候选

- **发布工程：** NSIS/MSI 或选定方案、macOS 签名/公证、Tauri updater 签名清单/通道、自更新、回滚、从旧版本迁移、卸载保留数据。
- **平台收尾：** CLI 安装/PATH/快捷方式、深链/文件关联、单实例参数、通知 action/权限、外部编辑器/shell/回收站、认证图片、代理/PAC/CA。
- **质量：** 性能 p50/p95 对比、冷启动/内存、安全测试、日志脱敏/崩溃路径、完整安装升级 E2E、可访问性/输入法/剪贴板回归。
- **清理：** 删除剩余 Electron/Node/TS 业务依赖与旧 stores；ADR/许可证/致谢/支持文档齐全。

**出口：** 可以交给真实用户 beta；全新安装、升级、回滚、卸载、数据迁移、认证、同步、冲突、PR 流程均可复现。

### M6（W59–W68）：Beta → GA

- 仅修复阻断/严重问题，冻结功能；每周缺陷/崩溃/锁/数据风险评审。
- 先内部和邀请 beta，再按渠道扩大；保留回滚版本和用户数据备份方案。
- 已知差异、升级说明、支持材料和许可证交付完成；产品负责人签收后 GA。
- 未用尽缓冲也不能提前跳过 M5 门槛；若时间不够，先缩 Copilot/非 Tier 0 的功能。

---

## 5. 建议的初始 Backlog（可直接拆票）

| ID | 任务 | 依赖 | 负责人 | 验收 |
| --- | --- | --- | --- | --- |
| GOV-01 | 固定基线、上游同步策略和 ADR-001 | 无 | 产品+架构 | 团队签字、链接进 repo |
| GOV-02 | 新应用身份/OAuth/更新源/签名/商标与许可证清单 | 无 | 产品+发布 | 所有账号/密钥 owner 明确 |
| QUA-01 | Tier 0 等价矩阵与旧 Electron oracle 录制脚本 | 无 | QA+各 owner | 每个流程有样本和验收人 |
| QUA-02 | fixture 语料和解析器属性/快照测试框架 | QUA-01 | QA+GIT | 首批语料在 CI 可重复 |
| TAU-01 | Tauri 2 骨架、Windows/macOS 构建与 CI | 无 | SH | 两平台空窗口构建成功 |
| TAU-02 | capabilities/CSP、日志/错误边界、命令事件管道 | TAU-01 | SH | 最小权限、错误/事件 E2E |
| APP-01 | domain 值对象/不变量与 unit tests | GOV-01 | APP | 领域测试独立于 IO |
| APP-02 | contracts v0 与 TS 类型生成 | APP-01 | APP | RepositoryView/Status/CommitChanges |
| GIT-01 | GitCliEngine 结构化执行、env、错误与进度 | GOV-01 | GIT | fake/fixture 测试 |
| GIT-02 | status/refs/log/diff 解析与语料测试 | GIT-01 | GIT | oracle 差分通过 |
| GIT-03 | RepositoryCoordinator 锁/租约/重启测试 | GIT-01 | GIT | 重叠路径/并发故障用例通过 |
| GIT-04 | stage/commit 类型化写操作与读回验证 | GIT-02/03 | GIT | 真实仓库集成测试 |
| APP-03 | GetRepositoryView 用例与 fake ports 测试 | APP-02/GIT-02 | APP | 无 TS 业务判断 |
| APP-04 | CommitChanges 完整用例与错误模型 | APP-03/GIT-04 | APP | stale/未知/hook 失败路径 |
| UI-01 | 仓库/状态/diff 纯展示组件进入 Tauri | TAU-01/APP-02 | UI | 两平台输入/滚动验证 |
| UI-02 | 提交视图与 generated commands 接线 | UI-01/APP-04 | UI | 提交后读回正确 |
| SH-01 | 菜单/快捷键、单实例和参数转发 | TAU-02 | SH | Tauri 菜单/第二实例测试 |
| SH-02 | 文件对话框、外链、编辑器、回收站 | TAU-02 | SH | 路径/协议 allowlist 测试 |
| SH-03 | 深链/OAuth 回调/文件关联 | SH-01 | SH | 冷启动/已运行/未安装场景 |
| SH-04 | 通知权限/发送/点击/action 实验 | TAU-02 | SH | Tauri/平台差异记录 |
| REL-01 | 安装器+签名/公证+更新器空壳 | TAU-01 | REL | 可安装/升级/卸载 |
| DATA-01 | SQLite schema/迁移/备份、仓库/偏好仓储 | APP-02 | APP+QA | 迁移/重启/恢复测试 |

> 第一周只把 `GOV-*`、`TAU-01`、`QUA-01`、`APP-01` 和 CI 拉进 Sprint 0；不要一次开完所有票。每个票的“完成”必须满足第 0 节 DoD。

---

## 6. 风险缓冲和决策规则

| 风险 | 触发信号 | 处理 |
| --- | --- | --- |
| Tauri/WebView 不兼容现有 UI | W4 前输入/菜单/滚动/拖放/样式出现阻断级差异 | 缩到小范围 UI 原型定位；通过 Rust/平台 API 定制或替换该组件；最迟 W12 给结论，不拖到发布前 |
| 更新/签名/安装无法闭环 | W10 发布 spike 不能完成自更新/安装 | 升级为 M2 首要任务，追加平台工程师；不能等业务完成才处理 |
| 代理/PAC/CA 不一致 | W12 企业网络场景失败 | 分 Git/API/WebView 三条路径定位；M3 前给出支持矩阵，必要时延后 GHE 的特定认证方式 |
| 通知 action/认证图片/拼写等无等替代 | 接管清单对应 spike 失败 | 走自定义 Rust 平台模块或明确降级/移出首版范围；记录在产品差异表 |
| 旧 TS 业务规则回流 | 新切片中 TS 出现校验、重试或状态推导 | CI 依赖规则拦截 + review 打回；把它们迁回 application/tests |
| 上游演进造成范围膨胀 | 新提交带来新业务/API/平台需求 | 基线冻结；只挑安全/关键修复；新功能先算预算并替换优先级 |
| 低估高风险 Git 操作 | 冲突/rebase/cherry-pick 状态异常或测试覆盖不足 | 原样以 Git 状态为准，暂停新功能；先稳定状态机和恢复测试，再继续 |
| 单点人员/知识风险 | 一项核心知识只有一人能做 | 每个工作流至少一人可 review；ADR、录屏和 fixture 作为交接 |

**缓冲规则：** 4–8 周在 M6 使用，也可在 M1/M3 闸门挪动，但不进入“必须完成任务”基线。范围变更必须从后续里程碑减去同等估算，不能只加不减。没有新的数据，不得在闸门之外重写基准计划。

---

## 7. 启动第一周（可直接执行）

**Day 1：** 开 Kickoff：确认 3 人角色、QA/产品投入、Tauri-only/业务全 Rust 边界；创建 ADR-001、风险清单和项目看板列（Backlog / Sprint / In Review / Blocked / Done / Accepted）。

**Day 2：** 固定 `c946f77`，编写 Tier 0 模板；把旧 Electron 启动并录制关键行为脚本；建新应用身份字段清单。

**Day 3：** 建 Cargo workspace 和 Tauri 2 空应用；配置双平台 CI、格式/lint/test、`cargo-deny`；锁定版本与 Rust 工具链。

**Day 4：** 写 domain 值对象/不变量初稿和 3 个 contracts 的形状（RepositoryView、Status、CommitChanges，先不追求全字段）；搭好 `GitCliEngine` 的结构化执行骨架，并做一次仓库发现 walkthrough；真正解析实现放到 Sprint 1。

**Day 5：** Sprint 0 Review：确认 M0 每项的实际证据；把下两周任务拆到可 1–2 天完成；登记所有未决 UI/通知/更新/代理风险负责人。

**本周不要做：** 不要开始搬 4600 行 Dispatcher；不要把 Electron 包进新应用作为临时壳；不要为每个模块建 trait/crate；不要先升级 React 或更换状态管理库。
