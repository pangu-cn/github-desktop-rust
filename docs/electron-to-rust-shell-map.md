# 舍弃 Electron：主进程功能由 Rust/Tauri 接管的清单

> 配套阅读：[总迁移方案](./rust-migration-plan.md)、[业务层全 Rust 重构方案](./rust-business-layer.md)、[Rust 化实施推进计划](./implementation-roadmap.md)
>
> 范围：**Electron 从第一天起就不作为新产品依赖，也不做 Electron sidecar/NAPI 桥接。** UI 暂时保留 React/TypeScript；窗口内的展示层运行在 Tauri 的系统 WebView 中，Electron 原来由主进程负责的能力由 Tauri 的 Rust 端、官方插件和少量平台 crate 实现。若连系统 WebView/TypeScript UI 也不要，那是另一条 Slint/iced 原生 UI 路线。

> **架构修订（2026-12-28）：** 桌面 GUI 已切换为原生 Rust/GPUI，不再使用 Tauri、
> 系统 WebView、React/TypeScript 或 Tauri 插件；见
> [ADR-0002](./adr/0002-gpui-native-desktop.md)。因此本文中的 Tauri 负责方、插件选型、
> WebView 网络栈和 Tauri 发布流程均属于历史映射，需要按 GPUI 与平台 API 重新设计。
> “不交付 Electron”“不用 Node 业务边车”“业务规则在 Rust”“写操作不自动重放”
> 这些约束仍有效；Electron 原有能力的清单仍可作为需求检查表。

## 0. 先划清 Tauri 替代了什么

Tauri 2 的桌面进程和业务后端是 Rust 二进制；窗口使用 `tao`，WebView 使用 `wry`：

- Windows 用 WebView2（Chromium 内核，随系统/Edge 提供）；
- macOS 用 WKWebView（WebKit）。

因此它是**没有 Electron 的桌面应用**，但不是“全部代码都是 Rust、没有 WebView”：UI 仍是 WebView 里的 React/TS。如果“全 Rust”指连 UI 也不保留 JS，就应该改用 Slint/iced 等原生 UI，并重新估算；本文不把 Tauri 描述成纯 Rust GUI 工具包。

旧 Electron 应用只作为本地行为 oracle（对照实现），用于录制菜单、快捷键、协议、弹窗、通知和错误路径；它不参与新产品的发布、更新或数据写入。

## 1. Electron 功能 → Rust/Tauri 负责方

| Electron/现有能力 | 新实现 | 注意点 |
| --- | --- | --- |
| 主进程入口、应用生命周期、单实例 | Tauri `Builder` / `setup`；`tauri-plugin-single-instance` | 二次启动把文件/URL/CLI 参数转交给已运行实例，并聚焦对应窗口；退出前让 Rust 服务完成落盘 |
| 创建/管理主窗口、窗口尺寸位置、最小化/最大化/关闭 | `WebviewWindowBuilder`；`tauri-plugin-window-state`；Tauri 窗口 API | macOS 的 hidden titlebar/traffic lights、Windows 自定义标题栏需单独验证；可保留纯展示的 React 控件，但状态由 Rust/窗口 API 提供 |
| macOS 首次启动的“移到 Applications”检查/提示 | Rust 检查应用包所在位置；Tauri 路径 API + React 提示框；必要时调用 Finder | Tauri DMG 通常让用户拖入 Applications，但“未移动时提示/移动”若保留，需要自己实现并处理无权限、从只读卷运行等情况 |
| 主菜单、动态菜单状态、快捷键 | Tauri 2 的 `MenuBuilder`、`SubmenuBuilder`、`MenuItem`、`PredefinedMenuItem` 和菜单事件；Rust 生成菜单状态 | 现有代码的 `build-default-menu`/菜单状态更新作为行为规格；Windows 定制菜单条可保留 React 渲染，菜单模型和动作由 Rust 生成。全局 OS 热键只有确实需要时才用 `tauri-plugin-global-shortcut` |
| 右键菜单、拼写检查菜单 | Tauri 菜单 `popup`；WebView 原生拼写检查/建议的可用性按平台验证 | Electron 的拼写建议菜单和自定义右键菜单不会自动等价；必要时实现 Rust 菜单模型 + WebView 文本检查能力，单独列验收 |
| 自定义协议、深链、OAuth 回调、文件打开 | `tauri-plugin-deep-link`；Tauri 的打开事件（如 macOS 的 `RunEvent::Opened`）；Rust `clap`/`std::env::args` 解析 CLI | 新协议名、bundle ID 不能复用官方 app；协议/文件关联在未安装、升级、第二实例下的行为都要测 |
| 系统通知、通知权限 | `tauri-plugin-notification` 起步 | 如果要求操作按钮、点击后精确路由、Windows toast activation 或 macOS `UNUserNotificationCenter` 的完整回调，插件不够的部分用 `windows`/`objc2` 等平台 API 补；通知权限和焦点恢复单独验收 |
| 文件/目录选择对话框 | `tauri-plugin-dialog`（或直接 `rfd`） | Rust 侧再次校验路径/仓库范围，不因 UI 选中就默认可信 |
| 打开浏览器/编辑器、在文件管理器显示、移到回收站 | `tauri-plugin-opener`；`opener`/`trash` 等；自定义外部编辑器发现与启动 | 外链必须限制协议；不能给前端一个可打开任意程序的通用接口。编辑器和 shell 的发现、参数拼装留在 Rust |
| 剪贴板、拖放 | `tauri-plugin-clipboard-manager`；Tauri 窗口 drag-drop 事件；`arboard` 可选 | 拖入路径由 Rust 校验、转成仓库相对路径/身份；不能只相信前端传来的路径 |
| Windows 上的 CLI 安装、PATH、快捷方式、卸载钩子 | `windows` crate/安装器钩子 + Rust CLI trampoline；Tauri bundler 生成 NSIS/MSI（按选定的分发方案） | Electron 的 Squirrel `Update.exe` 生命周期不能照搬；需实现新安装/升级/卸载语义并保留用户数据 |
| 自动更新、版本/通道、签名文件 | `tauri-plugin-updater` + 自己的发布清单/更新源；NSIS/MSI、macOS `.app`/DMG + notarization | 更新器签名与 OS 代码签名分开；新应用不能复用 GitHub Desktop 的更新端点、签名密钥、公钥或发布身份；增量/回滚策略需单独做 |
| 崩溃界面、未捕获异常、日志 | Rust `tracing`/`tracing-appender` 文件日志和 panic hook；WebView 未捕获错误经事件上报；必要时独立 crash reporter 进程 | Electron 的 `crash-window`/异常报告不是自动等价；启动早期 panic 也要有落盘路径，日志脱敏规则不得改变 |
| 同源/认证图片、请求头过滤、网络拦截 | Rust 侧受控 HTTP 客户端；通过 Tauri 自定义 URI 协议或受权资源端点提供私有图片/头像 | Tauri 没有 Electron `webRequest` 的等价全局拦截器；不能假定 `session.webRequest` 可以照搬。token 不能拼进可被页面读出的 URL/日志 |
| 主题、高对比度、窗口背景色 | Tauri 窗口主题 API/平台主题事件 + CSS `prefers-color-scheme`；主题数据由 Rust 持久化 | 验证 Windows 高对比度和 macOS 外观切换；不要把平台主题判断再做一份到业务层 |
| 代理、证书信任、网络栈 | Rust HTTP 客户端（`reqwest`）+ 平台代理/证书发现；Git CLI 自己配置代理 | Electron 的 session 代理/PAC 并非自动继承。WebView、Rust API、Git CLI 是三条网络路径；认证代理、PAC、企业 CA、客户端证书单列里程碑 |
| 用户数据目录、GUID、单实例存储 | Tauri 路径 API + Rust 服务；`uuid` 生成新的 app 身份数据 | 新目录与新应用 ID；旧 Electron 数据通过导出/导入迁移，不直接读 Chromium 的 IndexedDB |
| 安全策略/IPC 信任边界 | Tauri capabilities 最小权限、CSP、只暴露类型化 command；Rust 侧校验 `repo_id`/路径/账号作用域 | 不再使用 `nodeIntegration`/`contextIsolation:false`；禁止通用 `shell/fs`/`http` 命令暴露给 WebView |
| 开发热重载、DevTools | `tauri dev`；仅开发构建开启 devtools；生产关闭 | 不再复用 Electron 的 Forge/esbuild 主进程启动方式；CI 要验证生产配置 |

## 2. 需要 Rust 平台模块/额外依赖的部分

Tauri 官方插件覆盖不到或需要精确产品行为的地方，建议作为 `infra/platform` 的显式模块，而不是散落在 Tauri command 中：

- **Windows：** `windows` crate：注册表/协议关联、PATH 与安装路径相关操作、通知 activation、文件管理器集成；必要时调用 Shell API。
- **macOS：** `objc2`/平台框架绑定：UserNotifications 完整交互、Dock/菜单栏/文件打开事件等 Tauri 高层 API 未覆盖的行为。
- **通用：** `clap`（CLI 参数）、`uuid`（本地稳定 ID）、`directories` 或 Tauri path resolver（路径）、`keyring`（凭据）、`semver`（版本判断）、`tracing-appender`（日志轮转）、`trash`（回收站）。

先以 Tauri 官方 API 为准；能通过官方插件解决的就不手写平台代码。平台模块封装后给业务层一个小接口，例如“打开外部编辑器”“安装 CLI”“显示可交互通知”，避免 Tauri command 里出现平台 `cfg` 大段分支。

## 3. 无 Electron 的落地顺序

### 第 0 步：保留对照，不保留运行时

在原仓库/本地环境保留 Electron 版本用于行为对照和测试录制，但不把它作为产品的过渡壳。固定一份功能清单：

- 窗口：快捷键、标题栏、关闭/重启、窗口位置、全屏/缩放；
- 菜单：每一项文本、启用条件、快捷键、动态菜单状态；
- 深链/CLI：协议名、参数、重复启动、登录回调、文件打开；
- 通知：权限、点击、按钮、跳转仓库/PR；
- 外部程序：浏览器、编辑器、Finder/Explorer、终端、回收站；
- 升级：安装/升级/卸载/回滚/数据保留；
- 安全/网络：认证图片、代理、CA 证书、证书错误。

用这些录制结果作为 Tauri 实现的验收规格。旧 Electron 代码可以 `grep`/阅读，但新构建不得依赖 `electron`、`electron-forge`、`@electron/*`、`dugite` 的 Node 绑定或 Node 内建模块。

### 第 1 步：先搭 Tauri 壳和 Rust 业务骨架

从第一天建立 `apps/desktop`（Tauri 2）+ `crates/domain`、`application`、`contracts`、`infra`：

1. Tauri config、capabilities、CSP、窗口、菜单、单实例、深链、文件对话框；
2. Rust `tracing`、panic 边界、错误 DTO、路径/数据类型；
3. `GitEngine` 的 CLI adapter（所有写入和联网仍走 Git CLI）和“打开仓库 → status/diff”首个只读业务切片；
4. 只把旧 React 展示组件/样式搬到 Tauri WebView，事件处理器逐步改为调用生成的命令；旧的 Node 导入、API 客户端、数据库/store 不搬过去。

这一阶段不需要能发布完整产品；它是 Tauri-only 的纵向切片，不能为了“先跑起来”重新引入 Electron/Node 业务边车。

### 第 2 步：先完成首个真实流程

按 [业务层全 Rust 重构方案](./rust-business-layer.md) 的切片推进。建议首个流程仍是：

**打开仓库 → status/diff → 选择文件 → commit**

它需要在 Tauri 内跨过原生窗口、IPC 契约、React 展示、Rust Git 用例、锁和错误恢复，能最早证明“没有 Electron”不是只换了空窗口。若这个切片需要 Electron 才能跑通，说明边界还没拆对，不继续铺开。

### 第 3 步：系统能力与发布能力

按优先级补齐：菜单/快捷键 → 对话框/外链/编辑器 → 通知 → 深链/单实例 → **安装、签名、更新、回滚**。更新与签名应尽早有空壳 spike，不能等到最后；否则功能完成后仍无法发布或升级。

### 第 4 步：清理与硬门槛

- `package.json` 不再有 `electron`、Electron Forge、`dugite` 的渲染进程依赖；构建产物不捆绑 Electron/Chromium/Node 运行时（系统 WebView 除外）。
- 源码里没有“Electron 过渡模式”开关；旧 Electron app 只留在行为对照文档/标签或独立分支。
- 所有 Tauri command 是薄适配器；业务层在 Rust；UI 只做展示和临时交互状态。
- 新版本通过 Windows/macOS 的安装、更新、卸载、深链、单实例、通知、外部编辑器、认证图片、代理/证书 E2E。

## 4. 最容易漏的迁移项

1. **把 Tauri 当成“换个 webview”**：`webRequest`、拼写检查、通知点击回调、菜单状态、文件关联、安装生命周期都不同，必须按平台对照。
2. **在 TS 里继续写业务适配逻辑**：旧 `Dispatcher` 只允许变成“类型转换 + 调用 Tauri command”的薄层；校验、重试、`allowed_actions`、账号作用域在 Rust。
3. **过早启用自定义标题栏/菜单**：Tauri 窗口装饰和原生菜单先跑通，再做品牌化替换；否则会把窗口问题误判为业务问题。
4. **代理/PAC/CA 被漏掉**：Git CLI、Rust API、WebView 是独立网络栈；企业环境需要在三个路径分别测试。
5. **旧应用数据路径直接沿用**：新 bundle ID/userData/数据库迁移要独立；缓存可以重建，仓库注册表、账号关系、偏好不可丢。
6. **许可证/身份**：新 OAuth 应用、更新源、签名密钥、图标/名称/协议/CLI 名称；Git/LFS/SSH 等外部二进制仍有各自的许可证和分发义务。
