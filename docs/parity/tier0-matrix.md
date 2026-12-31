# Tier 0 等价矩阵（初始版）

> 状态：**Draft**，Sprint 0 将由各工作流 owner 补全验收样本与负责人。
>
> 基线：`desktop/desktop` 提交 `c946f77`；新实现：GPUI 原生桌面 + Rust 业务层（见 [ADR-0002](../adr/0002-gpui-native-desktop.md)）。
>
> 状态值：Not started / In progress / Blocked / Pass / Accepted deviation。

| ID | 用户流程/能力 | 旧实现来源 | 验证方式 | Owner 工作流 | 状态 |
| --- | --- | --- | --- | --- | --- |
| REPO-01 | 打开本地仓库并显示分支、status、文件变更 | app-store/workspace、lib/git/status | 真实仓库 fixture + 只读 oracle 差分 + E2E | GIT/APP | In progress |
| REPO-02 | 添加/移除仓库、别名、缺失/移动、仓库列表顺序 | repositories-store、app-store | 场景测试 + 迁移数据测试 | APP | Not started |
| GIT-01 | 文件/行选择暂存、取消暂存、discard | update-index、diff 选择逻辑 | 写后读回 + 部分暂存 golden + E2E | GIT/APP | In progress |
| GIT-02 | commit、amend、提交信息、co-author、hooks 输出和拒绝 | commit、hooks、managed-commit-identity | 临时仓库集成 + hooks fixture + UI E2E | APP/GIT | In progress |
| GIT-03 | 分支创建、切换、重命名、删除，detached HEAD | branch/checkout | 分支矩阵 + 错误路径 + E2E | GIT/APP | In progress |
| GIT-04 | 历史、compare、提交详情和 diff（文本/二进制/图片/重命名） | log、diff、history UI | 语料 fixture + oracle 差分 | GIT | In progress |
| GIT-05 | merge、rebase、cherry-pick、revert、squash、undo、冲突 | merge/rebase/cherry-pick/多提交操作 | 冲突状态机 + 中止/重启 + E2E | GIT/APP | In progress |
| GIT-06 | tag、stash、worktree、submodule、LFS | tag/stash/worktree/submodule/lfs | 每类真实仓库 fixture + 错误/恢复 | GIT | Not started |
| ID-01 | 登录、登出、多账号、token 轮换/失效、GHE | accounts-store、credential-sessions、OAuth | 假 OAuth/本地服务 + 安全测试 | ID | Not started |
| ID-02 | 仓库→账号绑定，Git HTTPS credential/askpass 只取对应账号 | repository account assignment、trampoline | 多账号场景 + 凭据泄漏检查 | ID/GIT | Not started |
| SYNC-01 | clone/fetch/pull/push、进度、取消、非快进和认证失败 | clone/fetch/pull/push | 本地 bare remote + 慢速/失败假服务 + E2E | GIT/APP | Not started |
| SYNC-02 | SSH、系统代理、PAC、CA、客户端证书 | SSH 配置、proxy、trampoline | 企业网络矩阵 + 三网络栈对照 | GIT/ID | Not started |
| FORGE-01 | 仓库元数据、可访问性、fork/publish、默认分支 | api.ts、repositories-store | 假 GitHub API + 真实只读 smoke | FORGE | Not started |
| FORGE-02 | PR/issue/check 的列表、详情、缓存、分页、限流 | api.ts、PR/issue/check stores | 分页/限流/账号隔离测试 | FORGE | Not started |
| FORGE-03 | 通知、跳转、权限和 action | notifications、desktop-notifications | 平台通知 + 点击路由 + 权限拒绝 | FORGE/SHELL | Not started |
| SHELL-01 | 窗口、菜单/快捷键、单实例、深链、文件关联、文件对话框 | main-process/window/menu/protocol | Windows/macOS E2E + 冷启动/已运行场景 | SHELL | Not started |
| SHELL-02 | 外部编辑器、浏览器、Finder/Explorer、终端、回收站、剪贴板、拖放 | main-process/shell、drag-drop | 路径/协议 allowlist + 手动/E2E | SHELL | Not started |
| SHELL-03 | 认证图片/头像、拼写检查、通知 action 等桌面壳能力差异 | authenticated-image-filter、spellcheck menu | GPUI/平台能力差异清单 + 产品接受/补齐 | SHELL/ID | Not started |
| DATA-01 | 设置、仓库注册表、偏好、旧数据导出/导入、备份 | IndexedDB stores、local storage、keytar | 迁移往返 + 版本升级测试 | APP/DATA | Not started |
| REL-01 | 安装、升级、回滚、卸载、CLI PATH、签名/公证 | Electron Forge、Squirrel、release assets | 两平台安装/升级/卸载 E2E | REL | Not started |
| SEC-01 | 原生桌面权限边界、无 WebView/Node/Electron 交付链、无 token 泄漏、最小服务入口 | Electron security 设置、现有安全测试 | 依赖检查 + 权限测试 + 日志扫描 | SHELL/QA | Not started |

## Owner 与登记规则

- 每个流程在开始实现前必须有唯一 owner、旧实现行为来源、至少一个可重复的验证样本。
- 只读差异要么修复为零，要么写明产品接受的偏差和理由；写操作不做两个实现同时执行。
- 每次切片切换时更新状态、关联测试/提交/已知问题和下一动作。
