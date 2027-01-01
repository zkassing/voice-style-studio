# 口播练声室 · Voice Style Studio

一款面向自媒体创作者的 **100% 纯 Rust 跨平台原生桌面软件（macOS & Windows · Tauri 2 + Rust + SQLite + whisper-rs）**。零 Python 依赖，通过「AI 随机出题 → 10 分钟长表达录音 → 本机离线 Whisper 原生转文字 → 持续沉淀个人口播风格档案」的闭环，让 AI 以后替你写稿时越来越像你亲口说的话。

## 核心特性

- **100% 纯 Rust 后端（零 Python 依赖）**：内置 `whisper-rs`（macOS 启用 Metal GPU 加速）进行离线语音识别，并用纯 Rust 实现中文口播风格统计与 Markdown 档案生成；前端内置 16kHz PCM16 WAV 编码，免装 Python 与外部脚本。
- **首次启动沉浸式设置向导**：初次打开自动引导配置 **头像与显示名称 → 浅色 / 深色 / 跟随系统主题实时预览 → 自动检索本机已有离线 ASR 模型或一键下载（支持断点/取消/速度显示）**，完成后平滑过渡进入主程序。
- **本地 SQLite 数据库存储**：所有设置、录音元信息、逐字稿、人工校对文本、原声金句、防丢草稿、自定义头像与 AI 出题去重历史统一持久化到本地 `voice_style_studio.db`（内嵌 `rusqlite`）。
- **双平台原生系统设计**：
  - **macOS**：严格对标 macOS「系统设置」双栏布局与原生 `sidebar` 毛玻璃材质、顶部悬浮通透导航栏，自动跟随系统浅/深色、玻璃着色度与强调色。
  - **Windows 11**：自动启用 Windows 11 原生 **Mica / Acrylic** 材质与 **Fluent Design** 风格（Segoe UI Variable 字体、右上角 Fluent 窗口控制按钮、NavigationView 左侧 3px 强调色指示条、Fluent 开关与控件、`Ctrl` 快捷键体系）。
- **纯 AI 随机出题（DeepSeek）**：支持「随便 / 一个词 / 辩题 / 问题」四种出题形式，自动避开数据库中的历史题目，附带 3 条折叠式防卡壳提示。
- **应用内检查更新**：在「通用 → 软件更新」中自动检测 GitHub Releases 新版本，按当前操作系统精准匹配 macOS（`.zip`）或 Windows（`.exe`）安装包下载。

## 本地开发与打包

前置依赖：Node.js 20+、Rust Toolchain、`cmake`（编译 `whisper.cpp`）。

```bash
npm install
npm run dev                      # 开发模式运行
npm run build -- --bundles app   # macOS 打包 .app（含 Metal 加速）
npm run build -- --bundles nsis  # Windows 打包 .exe 安装包
```

## 双平台自动发版

推送 `v*` tag 后，GitHub Actions 将自动并行构建 **macOS `.zip`** 和 **Windows `.exe`** 并发布到 GitHub Releases：

```bash
git tag v1.2.0
git push origin v1.2.0
```
