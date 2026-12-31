# ADR-0001：Tauri-only，由 Rust 承担业务层

- 状态：Superseded（Tauri/WebView/React 展示层部分由 [ADR-0002](./0002-gpui-native-desktop.md) 取代）
- 日期：2026-12-28
- 决策者：项目发起人与架构负责人
- 相关文档：[总迁移方案](../rust-migration-plan.md)、[业务层全 Rust 方案](../rust-business-layer.md)、[Tauri 接管清单](../electron-to-rust-shell-map.md)、[推进计划](../implementation-roadmap.md)

> **后续变更（2026-12-28）：** 桌面 GUI 已改为原生 Rust/GPUI，现有实现见
> [ADR-0002](./0002-gpui-native-desktop.md)。本 ADR 中关于 Tauri 2、系统 WebView、
> React/TypeScript 展示层的决策与平台插件清单不再代表当前路线；其中“不交付
> Electron”“业务层全部 Rust”“首版由 Git CLI 写入”“写操作不双跑/不自动重放”
> 等业务原则继续有效。

## 背景

GitHub Desktop 当前由 Electron 主进程、React/TypeScript 渲染进程、`dugite`
调用 Git CLI、IndexedDB 和 `keytar` 组成。渲染进程开启 Node 权限，业务编排主要在
`AppStore` 和 `Dispatcher` 中。把它迁到 Rust，不能只把 Git 命令换成一个 Rust
进程，否则业务状态和规则仍有两套。

## 决策

1. **Electron 不进入新产品的交付链路。** 不做 Electron sidecar、Node 业务桥或
   N-API 过渡层。旧 Electron 应用只用于本地行为对照、录制测试样本和提取展示
   组件样式，不参与新应用的发布、更新或数据写入。
2. **桌面壳使用 Tauri 2，由 Rust 端负责。** 窗口、菜单、单实例、深链、文件
   对话框、通知、程序外链、自动更新、安装器和平台集成，使用 Tauri 官方 API/
   插件，必要时用 `windows`、`objc2` 等平台 crate 补齐。
3. **业务层全部由 Rust 实现。** 领域模型、校验、状态派生、用例编排、并发与
   恢复策略、Git/GitHub 访问、账号认证、持久化都归 `application`/`infra`。
   React/TypeScript 暂留为 Tauri 系统 WebView 的展示与交互层，负责组件树、
   焦点/选择/滚动/输入缓冲等纯 UI 状态。
4. **Git 的兼容性执行器仍是 Git CLI。** 首版所有写操作、联网操作、hooks、
   credential/askpass、SSH、LFS、submodule 和 worktree 均由 Git CLI 执行。
   `gix` 只用于通过差分测试且有明确收益的只读快路径。
5. **架构以用例为中心。** `domain` 不依赖 I/O；`application` 不依赖 Tauri；
   `contracts` 定义 serde/TS 边界；`infra` 才依赖进程、SQLite、网络和平台 API。

## 开发期应用身份

为了让脚手架可运行，暂用：

- 产品显示名：`Desktop Rust`
- Cargo/包前缀：`ghd-*`
- Tauri identifier：`dev.dovehome.desktoprust`

这些只是开发标识，不是发布决定。对外签名、公证、自动更新、OAuth 应用、协议、
CLI 名称和正式产品名之前，必须另写发布身份 ADR。不得复用 GitHub Desktop 的
官方 OAuth secret、更新源、签名密钥、图标或商标。

## 结果

- 新构建不包含 Electron/Node 业务运行时；Tauri 使用系统 WebView2/WKWebView。
- 迁移期间同一用户流程旧 Electron 实现与新 Tauri/Rust 实现可以在开发/测试环境
  做只读对照；写操作不得双跑或自动重放。
- Tauri 的 WebView、通知 action、代理/PAC/CA、认证图片和更新器差异必须作为
  产品验收项处理，不能用“退回 Electron”作为交付退路。
- UI 暂时保留 React/TypeScript 是过渡决定；若以后要求 UI 也是 Rust，另立
  Slint/iced 原型与估算，不改变本 ADR 的业务边界。
