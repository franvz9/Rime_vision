# 更新说明（Changelog）

## v0.6.0 (2026-12-19)

#### 🆕 新增功能

- **词典管理支持搜索词条**：搜索框同时匹配词条文字与编码，支持无声调拼音（`biao qing`）与连写拼音（`biaoqing`）命中带调编码（`biǎo qíng`），大小写无关、实时过滤；新增「清除」按钮与「匹配 N 词条」统计，空结果显示「未找到匹配词条」。
- 词典词条加载移至后台线程，大数据量（3 万+词条）逐键搜索不卡界面。

#### 🛠 修复

- 主题外观：编辑配色时「高亮文字」被「高亮编号色」覆盖（字段映射冲突），两者现已独立读写；「高亮背景」修正为候选高亮背景字段。
- 主题外观：复制主题时丢失未编辑字段（高亮背景/注释色/边框色等）；保存后与切换亮/暗主题页签时选中项错位。
- 兼容 Weasel 系第三方主题（如 apple-mist）的 `hilited_label_color` 键名，此前读取丢失导致编辑器显示白色兜底、保存副本丢字段。
- 关闭窗口后点击 Dock 图标无法恢复主窗口（现注册 macOS reopen 事件，关窗后点 Dock 即重建主窗口）。
- **9 个表单弹窗（主题编辑、新增词条、批量删低频、快捷键编辑、标点编辑、备份创建/恢复/对比、同步设置）的「保存/取消」按钮此前不渲染**，只能盲按回车提交；已迁移 AlertDialog 恢复按钮，取消按钮统一中文化。

#### 📦 下载

| 平台 | 架构 | 文件 |
|------|------|------|
| macOS | Apple Silicon (arm64) | `WeaselVision_0.6.0_arm64.dmg` |
| macOS | Intel (x64) | `WeaselVision_0.6.0_x64.dmg` |
| Windows | ARM64 | `WeaselVision_0.6.0_Windows_arm64.zip` |
| Windows | x64 | `WeaselVision_0.6.0_Windows_x64.zip` |

## v0.5.0 (2026-11-21)

### 🎯 核心特性：GPUI 原生前端（weasel-gpui）

本次版本将前端从 Tauri 2 + Vue 3 全面迁移为 GPUI Rust 原生渲染，并移除旧双轨代码（Tauri 薄壳、Vue 前端、Swift 归档版）。

#### 架构

- **crates/rime-core**：纯逻辑库（rime 配置解析 + 12 个 service 业务模块），零 UI 依赖。
- **crates/weasel-gpui**：GPUI 原生前端，13 个页面全量迁移（通用/主题外观/语言模型/备份管理/词典管理/同步管理/高级设置/方案列表/方案配置）。
- **已移除**：src-tauri 委托薄壳、Vue 3 前端、Node 构建链、archive/RimeVision（Swift 版）。

#### 📦 下载

| 平台 | 架构 | 文件 |
|------|------|------|
| macOS | Apple Silicon (arm64) | `WeaselVision_0.5.0_arm64.dmg` |
| macOS | Intel (x64) | `WeaselVision_0.5.0_x64.dmg` |
| Windows | ARM64 | `WeaselVision_0.5.0_Windows_arm64.zip` |
| Windows | x64 | `WeaselVision_0.5.0_Windows_x64.zip` |

#### 新增功能 / 体验

- 侧边栏支持自由拖拽（最小 170px，最大窗口 1/3 宽度）。
- 配置文件名超链接，点击在文件管理器中定位。
- 各列表页独立滚动体系（词条/标点/快捷键支持上下左右双轴滚动）。
- 快捷键与标点配置统一为「行摘要 + 点击弹窗编辑 + 新增弹窗」交互。
- 语言模型批量挂载弹窗所见即所得（已挂载默认勾选，保存按差异同步挂载/卸载）。
- 全局 12px 基准字号，界面密度更紧凑。

#### 修复

- **Windows 自定义安装路径下找不到 WeaselDeployer.exe**：部署/同步现在优先读注册表 `HKLM\SOFTWARE\Rime\Weasel\InstallDir`（[#4](https://github.com/franvz9/Rime_vision/issues/4)）。
- 同步设置弹窗保存真正落盘（此前仅更新内存，重启丢失）。
- 词典管理工具条（搜索/排序/新增/导出/清空）正确挂载。
- 词典排序「词频 ↑」生效（排序键与 service 对齐）。
- 主题预览半透明颜色通道错位修正。
- 部署完成后主题页「使用中」标记即时刷新。
- 文件对话框全部异步化，修复导入主题时偶发崩溃。

#### 构建

- 项目级 rust-toolchain.toml 固定 Rust 1.100（gpui-pre 0.3.12 依赖 unstable `map_or_default`）。
- 发版 CI（release-gpui.yml）：tag 触发，4 产物矩阵（macos-14 / macos-13 / windows-latest / windows-11-arm）。
- Windows 为便携版 zip（单 exe 免安装）；macOS 为 dmg（未签名，需 xattr 移除隔离标记）。

## v0.4.0 (2026-08-31)

### 🎯 核心特性：方案级（Schema-Scoped）配置

本次版本将「方案配置」从全局配置中独立出来，支持**按方案**分别管理标点符号、快捷键、翻译器、候选词数等设置。

#### 新增功能

- **方案配置面板**：侧边栏新增「方案配置」入口，内部按「标点符号 / 快捷键 / 翻译器 / 候选词数」分组，并支持在「全局默认」与各方案之间切换查看与编辑。
- **方案列表升级**：
  - 两栏布局：左侧方案列表 + 右侧方案信息预览（名称、版本、作者、简介、依赖项）。
  - 支持**切换「使用中」方案**（写入 `user.yaml`，无需手动编辑）。
- **翻译器配置**：从通用设置迁至方案配置，支持按方案自定义（自动造词、句子输入、用户词典、上屏编码），并支持「恢复默认」。
- **候选词数**：迁至方案配置，支持按方案独立设置。

#### 修复

- **方案级配置读取不全**：解析 `import_preset` 引用（如 `symbols`、`default`），使方案标点/快捷键能读到预设引用的完整内容（此前方案标点仅读到部分内联键、快捷键仅读到自定义绑定）。
- **标点 `/` 直接上屏失效**：修复 patch 合并逻辑，保留字面 `/` 键，避免被路径拆分丢弃。
- **手写 nested-form 配置漏判**：兼容 `patch: punctuator: { half_shape: ... }` 嵌套写法，避免保存时误丢手写配置。
- **YAML 重复键导致方案加载失败**：容忍重复键（后者覆盖，与 Rime 行为一致），如 `wubi86_jidian` 方案的 translator 重复键不再导致面板报错。
- **Tab 切换丢失未保存编辑**：方案配置面板四个子面板常驻挂载，切换 Tab 不再丢失未保存改动。

#### 体验优化

- 保存按钮统一到各面板标题栏右侧，无需滚动到底部。
- 标点/快捷键的「新增」按钮统一到列表标题顶部，次级选项卡弱化以区分主次。
- 同步设置弹窗加宽，改善说明文字阅读。
- 移除通用设置中重复/废弃的候选词数与翻译器项。

### 📦 下载

| 平台 | 架构 | 文件 |
|------|------|------|
| macOS | Apple Silicon (arm64) | `WeaselVision_0.4.0_arm64.dmg` |
| macOS | Intel (x64) | `WeaselVision_0.4.0_x64.dmg` |
| Windows | ARM64 | `WeaselVision_0.4.0_Windows_arm64.exe` |
| Windows | x64 | `WeaselVision_0.4.0_Windows_x64.exe` |

---

## v0.3.0

- WeaselVision 跨平台版本首个稳定发布（Rust + Tauri）。
