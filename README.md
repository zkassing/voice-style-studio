# 口播练声室 · Voice Style Studio

一款面向自媒体创作者的 **macOS 原生桌面软件（Tauri 2 + Rust）**。通过「AI 随机出题 → 10 分钟长表达录音 → 本机离线 Whisper 转文字 → 持续沉淀个人口播风格档案」的闭环，让 AI 以后替你写稿时越来越像你亲口说的话。

## 核心特性

- **纯 AI 随机出题（DeepSeek）**：支持「随便 / 一个词 / 辩题 / 问题」四种出题形式，自动去重，附带 3 条折叠式防卡壳提示。
- **10 分钟+ 防丢录音舱**：对称实时声波、达标进度条、暂停/继续、每 30 秒自动防丢草稿备份，也支持直接把手机录音拖进窗口导入。
- **本机离线高精度转写**：自动调用本机 `ffmpeg` + `mlx-whisper`（`whisper-large-v3-turbo`）离线转写为带时间戳的逐字稿，支持自研 macOS 风格播放条（点击时间戳跳转回听、倍速切换）以及一键标星「最像我说的话」。
- **个人口播风格沉淀**：自动分析你的真实语速、气口句长、短句节奏、高频口癖、习惯起手词与收藏金句，支持 DeepSeek 深度人格提炼，并自动同步导出为 Markdown 风格档案（可直接接入你的文案规则目录）。
- **macOS 原生体验**：对标 macOS「系统设置」双栏布局与原生半透明材质，顶部通透导航栏，自动跟随系统浅色/深色模式、强调色与透明度设置。
- **应用内检查更新**：在「通用 → 软件更新」中自动检测 GitHub Releases 新版本并一键跳转下载。

## 本地开发与打包

前置依赖：Node.js 20+、Rust Toolchain、`ffmpeg`、以及本机 Python `mlx_whisper` 环境。

```bash
npm install
npm run dev      # 开发模式运行
npm run build    # 打包 macOS 原生 .app（输出到 src-tauri/target/release/bundle/macos/）
```

## 发布新版本

修改 `package.json`、`src-tauri/Cargo.toml` 和 `src-tauri/tauri.conf.json` 中的版本号后，打 tag 并推送即可触发 GitHub Actions 自动构建并发布 Release：

```bash
git tag v1.0.1
git push origin v1.0.1
```
