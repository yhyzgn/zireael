# Liora (`v0.7.0`) 接入 StarRift 性能与工程评估记录

记录时间：2026-12-30  
测试版本：`liora-components` / `liora-core` / `liora-theme` / `liora-icons` / `liora-icons-lucide` `v0.7.0`（GPUI 衍生版 `rev 743b4658`）

---

## 一、实测指标对比（Linux x86_64）

| 指标 | 接入 Liora 前（原生 GPUI 0.2.2） | 接入 Liora `v0.7.0`（仅用 focused crates） | 变化 |
|---|---:|---:|---:|
| Linux 发行包 (`starrift-linux-x86_64.tar.gz`) | `15 MB` | `22 MB` | **+7 MB (+47%)** |
| GUI 可执行文件 (`~/.local/bin/starrift`) | ~30 MB | **`52 MB`** | 明显膨胀 |
| 首次 Release 编译耗时 | ~25s | **1m 01s（CPU 21m 16s）** | 新增/重锁 269 个 crate |
| 增量 Debug 编译 (`sr-gpui`) | ~2.2s | **3.29s** | 增量表现良好 |
| 增量 Release 重编译 (`sr-gpui`) | ~7.1s | **10.43s** | 可接受 |

---

## 二、发现的 Liora 自身性能与架构问题（按优先级）

### [P0] `liora-components` 缺少 Cargo Feature 分层，强制打包重型工作台依赖
- **现象**：即使下游应用刻意避开 `liora` 全家桶 facade，仅引入 `liora-components` 使用基础控件（`Button`、`Input`、`Card`、`Switch`、`SettingsPage` 等），仍然会被无条件拉入并静态链接以下重型依赖：
  - PDF 渲染器：`hayro`
  - 公式与图表渲染：`latex-rust`、`mermaid-svg`、`usvg`、`resvg`、`tiny-skia`
  - 语法高亮与资源包：`syntect`、`two-face`（内置完整主题与语法定义）
  - 10 套 C 语言解析器：`tree-sitter` + `rust/typescript/bash/ini/sequel/toml/xml/yaml/json/md`
  - 终端与网络/二维码：`vt100`、`qrcode`、`rqrr`、`ureq` + `aws-lc-sys`
- **影响**：首次 Release CPU 时间飙升至 21 分钟，二进制体积膨胀至 `52 MB`。
- **改进建议**：在 `liora-components/Cargo.toml` 中将 `pdf`、`markdown`、`code-editor`、`terminal`、`charts`、`qrcode` 设为默认关闭或可选 feature，核心基础控件保持零重依赖。

### [P1] `Text` / `Title` 默认 `selectable: true`，高频刷新路径有额外开销
- **现象**：`Text::new(...)` 与 `Title::new(...)` 默认构造 `SelectableText` 路径（包含选区状态、ID 哈希与交互处理），对静态标签、按钮旁文案及 60fps 远程桌面顶栏遥测文本存在不必要开销。
- **StarRift 中的规避方式**：对所有非复制型静态文案显式调用 `.selectable(false)`，且远程桌面 60fps 视频画布保留原生 GPUI `canvas + paint_image` 直绘。
- **改进建议**：考虑默认 `selectable: false`（按需 `.selectable(true)`），或为只读高频刷新文本提供零分配轻量组件。

### [P1] `gpui_platform` 解析时强制锁定 `unicode-properties = "=0.1.3"`
- **现象**：即使在 Linux 桌面构建中，`gpui_platform` 依赖图仍拉入 `gpui_web`，其强锁定 `unicode-properties = "=0.1.3"`，容易与已有 `Cargo.lock` 中 `0.1.5` 产生版本冲突。
- **改进建议**：仅在 `cfg(target_arch = "wasm32")` 下引入 `gpui_web`，或放宽 `unicode-properties` 版本约束。

### [P2] `IconAssetSource` 在跨机独立分发时依赖外置 SVG 或 `build.rs`
- **现象**：`IconName::svg_path()` 默认附加 `?dev=<CARGO_MANIFEST_DIR>/assets/svgs/...`，在本机开发与安装环境下正常；但把单二进制拷贝到无 Cargo 缓存的机器时，需要同步打包 `assets/liora-icons/lucide/` 或接入 `liora-icons-optimizer` 构建脚本。
- **改进建议**：提供开箱即用的 `embed-lucide-common` feature 或更轻量的单行打包指引。

### [P1] Toast 静默丢失：`PortalLayer` 未自动挂载 `MessageManager`，需手动每帧调用 `render_messages(cx)`
- **现象**：仅按文档在 `Shell::new(...).overlay(PortalLayer)` 中挂载 `PortalLayer` 后调用 `toast_error`/`toast_success`/`toast_info`，所有 Toast 均不会显示，且无任何警告。
- **根因**：`PortalLayer` 仅消费当前帧 `push_passive_portal` 的内容，而 `MessageManager` 需由宿主应用在每次 `render()` 中显式调用 `liora_components::render_messages(cx)` 才会被推入 `PortalLayer`。
- **改进建议**：在 `PortalLayer::render` 内部自动调用 `render_messages(cx)`，或由 `Shell` 默认集成。

### [P0] 重入崩溃：`Switch::on_change` 与 `Input::on_enter` 回调内读写自身实体触发 GPUI `double_lease_panic`
- **现象**：
  1. 在 `Switch::on_change` 回调中同步调用 `switch.update(cx, |sw, cx| sw.set_checked(false, cx))` 会 panic：`cannot update liora_components::switch::Switch while it is already being updated`；
  2. 在 `Input::on_enter` 回调中调用 `input.read(cx).value()` 或 `input.update(cx, |i, cx| i.set_value(...))`（例如回车提交表单/解锁密码）会直接 panic：`cannot read liora_components::input::Input while it is already being updated`。
- **根因**：`Switch::render` 和 `Input::enter` 均使用 `cx.listener(...)` 持有自身实体的可变租借期间直接调用用户回调。
- **StarRift 中的规避方式**：`Switch` 回滚与 `Input::set_value` 改用 `cx.defer(...)`，`Input::on_enter` 表单提交改用 `window.defer(cx, ...)` 或直接使用回调参数 `val`。
- **改进建议**：Liora 所有交互控件（`Switch`、`Input`、`Checkbox`、`Select`）触发用户回调前均应先释放自身实体租借（或通过 `defer` / `WeakEntity` 派发）。

### [P0] 默认主题对比度问题：`#18A058` 绿色按钮自动算出黑色前景字
- **现象**：`liora-theme` 默认浅色主色/成功色 `#18A058` 的相对亮度 `L = 0.2604 > 0.1791`，导致 `liora_theme::filled_foreground()` 给实心绿色按钮、开关、复选框计算出了**纯黑文字和黑色图标**（黑字配绿底，视觉违和且不够清晰）。
- **StarRift 中的规避方式**：在 `widgets::apply_starrift_theme` 中覆写 `Config.theme` 的 `primary/success/danger/warning/info` 为亮度 `L < 0.179` 的高对比度色板（全部满足白字 WCAG AA `>= 4.83:1`），让所有 Liora 实心按钮/控件自动渲染 crisp 白色前景。
- **改进建议**：调整 `Theme::light()` 默认语义色亮度至 `< 0.179`（如 `#15803D` / `#2563EB` / `#DC2626`），或为语义按钮提供独立的 `on_primary` / `on_success` 前景 token，而不是仅靠单一 WCAG 亮度阈值反推。

### [P0] 字体渲染缺陷：Liora GPUI (`CosmicTextSystem`) 未设置可变字体 `wght` 轴，导致中文渲染为 Thin(100) 极细体
- **现象**：在 Fedora 等默认安装 `NotoSansCJK-VF.ttc`（可变字体，默认轮廓为 `Thin=100`）的 Linux 发行版上，使用 Liora 默认 `FontConfig::system()` 时，所有中文均退化为极细/发灰的 100 字重，与拉丁数字（静态 `NotoSans-Regular.ttf` 400）严重割裂。
- **源码根因**：`third_party/gpui/crates/gpui_wgpu/src/cosmic_text_system.rs:522` 的 `render_glyph_image` 调用 `swash_scale_context.builder(font_ref).size(...).hint(true).build()` 时未传入 `.variations(...)`（而上一版 `gpui 0.2.2` 的 `font-kit`/FreeType 路径会正确实例化 `Regular=400` 命名实例）。
- **StarRift 中的规避方式**：在 `FontConfig` 与根容器显式优先指定静态非 VF 中文字体（`WenQuanYi Micro Hei` / `Droid Sans Fallback` 等）。
- **改进建议**：在 Liora 维护的 `gpui_wgpu::CosmicTextSystem::render_glyph_image` 中根据 `face.weight` / 命名实例向 `swash` 传入 `wght` 变体坐标。

### [P1] 性能问题：`liora_core::ui_font_family(cx)` 未缓存，每次渲染重复扫描全部系统字体
- **现象**：`liora-core/src/lib.rs:830` 中 `ui_font_family(cx)` 每次调用都会执行 `cx.text_system().all_font_names()`（分配并克隆整个系统字体列表 `Vec<String>`），而被 `Text`、`Title`、`Input`、`Container` 在每次 `render` 时频繁调用；相比之下同文件的 `default_code_font_family` 却有 `DefaultCodeFont` 全局缓存。
- **改进建议**：在 `set_font_config` / `init_liora_with_options` / `load_custom_fonts` 时预解析并缓存 `ResolvedUiFont` 全局值，彻底消除渲染热路径的字体枚举开销。

### [P1] 字体继承不一致：`Shell` 未应用 `ui_font_family(cx)`，且 `Text`/`Title` 忽略父级 `text_style`
- **现象**：`Container` 在根节点调用了 `.font_family(ui_font_family(cx))`，但 `Shell` 未应用，导致 `Button`、`Tag`、`Checkbox`、`Segmented`、`Sidebar`、`Alert` 无法自动继承 `FontConfig.ui_families`；同时 `Text`/`Title` 在 `selectable: true` 时使用 `TextStyle::default()` 而非 `window.text_style()`，忽略父节点设置的 `font_family` 与 `font_fallbacks`。
- **改进建议**：在 `Shell` 根节点统一应用 `ui_font_family(cx)` / `ui_font_weight(cx)`，并在 `Text`/`Title` 的 `selectable` 分支从 `window.text_style()` 继承字体回退链。

### [P1] `PortalLayer` 与 `Shell::overlay` 不兼容，且 `MessageManager` 深色模式前景对比度有误
- **现象 1**：`Shell::overlay(...)` 默认将覆盖层包裹在右上角收缩容器（`positioned_overlays`，仅设 `top(16px).right(16px)` 且无宽高）中；而 `PortalLayer` 是 `.absolute().size_full()` 零固有尺寸 canvas。若将 `PortalLayer` 放入 `Shell::overlay(PortalLayer)`，其 `bounds` 会坍缩为 `0×0` 且原点在 `(viewport.width - 16, 16)`，导致 `toast_*` / `Modal` / `Drawer` 全部绘制到窗口右边缘之外而完全不可见。
- **现象 2**：`MessageManager::render` 不会自动在 `PortalLayer` 中触发，调用方必须额外在每帧调用 `render_messages(cx)`。
- **现象 3**：`liora-components/src/message.rs` 的 `message_style` 将 Toast 文字与图标前景色硬编码为 `theme.neutral.card`（浅色模式为白色，但深色模式为深色卡片背景 `#1E293B`），导致深色模式下 Toast 出现深色文字配深色语义底的低对比度问题。
- **StarRift 中的规避方式**：将 `PortalLayer` 移出 `Shell::overlay`，直接挂载在根容器 `div().relative().size_full().child(shell).child(PortalLayer)`，并在 `render_shell` 顶部调用 `render_messages(cx)`。
- **改进建议**：
  1. 在 `Shell` 中提供内建的 `.portal_layer()` 或在 `PortalLayer` 中强制使用 `Point::default()` + `window.viewport_size()` 而非父级 `bounds`；
  2. `PortalLayer::portal_root` 自动挂载 `MessageManagerGlobal`，无需调用方手动调用 `render_messages(cx)`；
  3. `message_style` 改用 `family.filled_foreground`（或白色 token），修复深色模式下的可读性。

### [P1] `gpui_linux` Wayland 全屏忽略 `display_id`，多屏副屏无法独立全屏
- **现象**：在多显示器 KDE Wayland 环境下，通过 `cx.open_window(WindowOptions { display_id: Some(display.id()), window_bounds: Some(WindowBounds::Fullscreen(display.bounds())), .. })` 为每个显示器打开全屏隐私幕布时，所有窗口都叠在当前主屏上，副屏没有任何画面。
- **源码根因**：`third_party/gpui/crates/gpui_linux/src/linux/wayland/window.rs:1966` 在进入全屏时硬编码了 `toplevel.set_fullscreen(None)`，未将 `display_id` 对应的 `wl_output` 传入 `xdg_toplevel::set_fullscreen(Some(output))`。
- **StarRift 中的规避方式**：Linux 下暂避免在主屏重复堆叠多个全屏窗口，并明确标注多屏全屏幕布需待 `gpui_linux` 支持指定 `wl_output`（或改用 `zwlr_layer_shell_v1`）。
- **改进建议**：在 `gpui_linux` Wayland 后端记录初始 `display_id` 对应的 `WlOutput`，在 `set_fullscreen` 时传入 `Some(&wl_output)`。

### [P2] `StatusBarItem` 字体偏大且与 `Shell::footer` 存在双边框/高度错位
- **现象**：`StatusBarItem::render` 将主文案硬编码为 `Text::sm()`（14px），在 28~32px 底部状态栏中显得过大且与 12px `detail` 副文本比例失调；此外 `Shell::footer` 默认高度 44px 且自带 `border_t_1`，直接嵌入 `StatusBar`（默认也带 `border_t_1`）会出现上下白边与双横线。
- **StarRift 中的规避方式**：`Shell` 显式设置 `.footer_height(px(28.0))`，`StatusBar` 加 `.borderless()`，并通过 `StatusBarItem::custom(...)` 统一使用 `11.5px` 桌面状态栏字号。
- **改进建议**：`StatusBarItem` 主副文本均默认使用 `xs`（11.5~12px），并提供 `Shell::status_bar(StatusBar)` 快捷方法自动消除重复高度与边框。

### [P2] `Segmented` 缺少 `set_value(&mut self, ...)` 方法
- **现象**：`Switch` 有 `set_checked`、`Input` 有 `set_value`，但 `Segmented` 仅有构建期 `.value(mut self)`，程序化跳转标签页（如主页点击「安全设置」跳到设置中心对应子页）时必须重建 `Entity<Segmented>`。
- **改进建议**：补充 `Segmented::set_value(&mut self, val: impl Into<SharedString>, cx: &mut Context<Self>)`。

---

## 三、已提交至 `yhyzgn/liora` 的 Issue 追踪索引

> 后续排查到新的 Liora 问题均直接向 `yhyzgn/liora` 提交 Issue 并在此表登记编号与规避状态。

| Issue | 级别 | 主题 |
| :--- | :--- | :--- |
| [#4](https://github.com/yhyzgn/liora/issues/4) | P0 | `liora-components` 缺少 Cargo feature 分层，强拉重型工作台依赖 |
| [#5](https://github.com/yhyzgn/liora/issues/5) | P0 | `Switch::on_change` / `Input::on_enter` 回调内读写自身实体触发 `double_lease_panic` |
| [#6](https://github.com/yhyzgn/liora/issues/6) | P0 | `gpui_wgpu CosmicTextSystem` 未传可变字体 `wght` 轴，中文渲染为 Thin(100) |
| [#7](https://github.com/yhyzgn/liora/issues/7) | P0 | 默认浅色 `#18A058` 导致 `filled_foreground()` 算出纯黑前景字 |
| [#8](https://github.com/yhyzgn/liora/issues/8) | P1 | `ui_font_family(cx)` 缺少全局缓存，每帧重复扫描系统字体 |
| [#9](https://github.com/yhyzgn/liora/issues/9) | P1 | `Shell` 未应用 `ui_font_family(cx)`，`Text`/`Title` 忽略父级字体回退链 |
| [#10](https://github.com/yhyzgn/liora/issues/10) | P1 | `PortalLayer` 放入 `Shell::overlay` 坍缩不可见；`MessageManager` 未自动挂载且深色对比度有误 |
| [#11](https://github.com/yhyzgn/liora/issues/11) | P1 | `gpui_linux` Wayland 全屏硬编码 `set_fullscreen(None)` 忽略 `display_id` |
| [#12](https://github.com/yhyzgn/liora/issues/12) | P1 | `Text` / `Title` 默认 `selectable=true` 带来额外开销 |
| [#13](https://github.com/yhyzgn/liora/issues/13) | P1 | `gpui_platform` 桌面端无条件拉入 `gpui_web` 并强锁 `unicode-properties = "=0.1.3"` |
| [#14](https://github.com/yhyzgn/liora/issues/14) | P2 | `StatusBarItem` 主文案硬编码 14px，且与 `Shell::footer` 叠加出现双边框与上下白边 |
| [#15](https://github.com/yhyzgn/liora/issues/15) | P2 | `Segmented` 缺少 `set_value` 方法；`IconAssetSource` 独立分发门槛偏高 |
