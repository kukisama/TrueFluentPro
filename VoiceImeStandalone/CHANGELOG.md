# 译见pro · 独立语音输入法更新日志

## v1.0.7 (2026-12-17)

### 问题修复
- **修复切换到搜狗等其他输入法后悬浮条残留重叠的问题**：在原生悬浮条桥接层（`ToolbarBridge.cpp`）的定时巡检中新增 `GetActiveProfile` 兜底核验，并将巡检间隔由 500ms 调整为 250ms。当系统活跃输入法不再是本输入法时，即使后台无焦点线程漏收 TSF `OnActivated(0)` 通知，也会在 250ms 内自动隐藏悬浮条并停止录音，避免与搜狗等第三方输入法状态栏叠加。

### 验证
- 双架构原生组件及 Rust Release 重新打包通过，`VoiceImeTests.exe` 全部 25 项测试通过（`failures=0`）。

## v1.0.6 (2026-12-17)

### 问题修复
- **修复短目录命名导致无法完成 TSF 系统注册的问题**：同步更新 C++ 原生注册助手 `VoiceImeRegister.exe`（`Registration.cpp`）的路径校验逻辑，新增 `IsValidPackageId` 校验函数，使其与 Rust 安装器 1:1 对齐，同时兼容新版 `v<版本>-<8..16位内容ID>` 目录与历史 64 位 SHA-256 目录。彻底修复 `v1.0.4`/`v1.0.5` 安装时因 `ValidateInstall` 返回 `E_ACCESSDENIED` 停留在 `installing` 阶段、导致 Windows 输入法列表不可见的问题。

### 验证
- `win-x64/VoiceImeRegistrationTests.exe` 与 `win-x86/VoiceImeRegistrationTests.exe` 全量通过（`failures=0`）。

## v1.0.5 (2026-12-17)

### 问题修复
- **彻底修复「关于」页更新日志卡片底边裁切与按钮重叠**：针对 Slint `Text(wrap: word-wrap)` 在 `preferred-height` 与 `HorizontalLayout` 下未显式绑定宽度时按单行高度估算的问题，在 `about.slint` 中统一按 `scroll.visible-width` 计算 `card-inner-width` 并显式绑定至所有折行文本，移除卡片手动高度覆盖，使多行条目首轮测量即可算出精确高度。

### 质量保障
- 在 `voice-ime-slint` 回归测试中新增 `100% / 150% / 200% DPI` 下的几何零重叠断言（校验卡片高度 ≥ 内容高度、退出按钮顶部 ≥ 卡片底边、滚动区完整容纳底部按钮）。

## v1.0.4 (2026-12-17)

### 架构与体验优化
- **精简本地部署目录命名**：安装目录由 64 位完整 SHA-256 哈希缩短为 `v<版本号>-<8位内容ID>`（例如 `v1.0.4-a1b2c3d4`），大幅缩短路径与自启命令长度；不提升版本号重新编译测试时仍会因内容 ID 变化自动落入新目录隔离占用 DLL，同时保留对历史 64 位目录的卸载与平滑升级兼容。
- **修复组件文件明细表列宽偏移**：在「设置 → 输入法管理」中固定状态（56px）、大小（84px）、修改时间（148px）列宽，仅「组件文件」列弹性伸缩并省略溢出，使表头与各文件行像素级对齐。

## v1.0.3 (2026-12-17)

### 视觉统一与界面修复
- **统一全局页面外壳与底部状态栏**：移除四个子页面各自重复的底部状态栏（同步移除语言页右下角冗余的「重新加载」按钮），收口至主窗口外壳共享同一套滚动边界与 40px 底部状态栏。
- **纯矢量重绘标题栏控制按钮**：最小化、最大化/还原、关闭按钮改用纯矢量 `Path` 绘制，彻底消除微软雅黑字体缺字形导致右上角关闭图标空白的问题。
- **消除横向溢出与右侧裁切**：所有 `ScrollView` 直接子容器显式约束 `width: scroll.visible-width;`，长路径、自启命令与提示横幅统一设置 `min-width: 0px; overflow: elide;`。
- **精简「关于」页与退出入口**：移除左侧导航栏的退出链接与提示文案，将「彻底退出配置界面」移至关于页最底部；GitHub 仓库改为纯图标按钮直达网页；精简更新日志与软件介绍文案。

## v1.0.2 (2026-12-17)

### 新增功能
- **新增「关于」页面与内置 Markdown 解析器**：左侧导航新增「关于」页签，展示项目简介、官方 GitHub Octocat 矢量图标入口（Win32 `ShellExecuteW` 打开，不拉起 `cmd.exe`），并内置零依赖块级 Markdown 解析器（支持 H1–H3、有序/无序列表、分隔线、代码块、段落及行内标记清理），优先加载同目录 `CHANGELOG.md` 并支持编译期内嵌回退。
- **「输入法管理」本地部署与文件透明化**：安装、卸载与刷新状态时实时展示本地部署目录、内容包摘要、`HKCU\...\Run` 登录静默自启状态与命令行，以及核心文件（Host / Tools / SQLite / x64 & x86 TSF DLL）的存在状态、大小与最后修改时间。
- **后台静默驻留与单实例秒开唤醒**：首次打开工具窗后，点击右上角关闭仅隐藏窗体（`hide()` + `run_event_loop_until_quit()`）留在后台；再次从悬浮条或快捷方式拉起时，通过当前用户 SID ACL 安全命名管道（`\\.\pipe\TrueFluentVoiceIme.Tools.<session>.<sid>`）在约 25ms 内唤醒原窗并切换到目标页签（零注入、零全局钩子，杀软友好）。

## v1.0.1 (2026-12-17)

### 界面修复
- **全自绘无边框深蓝标题栏**：移除原生 Windows 顶部标题栏，开启 `no-frame: true` 与 1px `#1C3B63` 边框，在 38px 深蓝页头集成拖动移动、双击最大化/还原、自绘控制按钮及右下角透明缩放抓手。
- **修复 UAC 弹窗与按钮比例**：显式约束 UAC 管理员授权确认弹窗高度，并为 `ImeButton` 固定高度与 `vertical-stretch: 0` 防止竖向拉伸；侧栏「用量」改用三柱纯矢量图标。

## v1.0.0 (2026-12-17)

### 架构升级与启动提速
- **纯原生 Slint（`winit` + `software` 纯 CPU 渲染）工具窗**：以 `voice-ime-slint` 完整重绘「设置」「语言与翻译」「用量」三大主页签及全部 9 个子页签（含自定义柱状图、水平分布条、100 句分页原文抽屉），彻底移除 WebView2 与 GPU 硬件加速依赖，兼容 Windows Server 2016+ 与远程桌面；窗口冷启动由 ~0.8–1.5s 降至 ~70–80ms，私有内存降至 ~7.8 MB（原 `voice-ime-tauri` 完整保留供对照）。
- **杀软友好的开机静默常驻**：安装输入法时自动写入标准 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 登录自启（任务管理器「启动应用」透明可见），卸载时自动清理，彻底消除首次 `Win+Space` 切换时的进程冷启动与杀软同步扫描卡顿。
- **缩短首次 `F8` 录音响应链路**：WebSocket 握手默认直传 `Ocp-Apim-Subscription-Key` 省去首次同步 HTTPS `/sts/v1.0/issueToken` 往返；`reqwest::Client` 改为 `OnceLock` 懒初始化；移除 150ms 提前丢弃预热的限制实现无缝接力；WebSocket 握手后并发推进 `speech.context` 发送与 WASAPI 麦克风初始化。
- **守护进程非阻塞初始化与体积瘦身**：命名管道监听不再等待原生悬浮条 DLL/GDI+ 初始化；Release 构建开启 `strip = "symbols"` 与 `codegen-units = 1`，`TrueFluentVoiceImeHost.exe` 由 8.85 MB 降至 4.06 MB。
