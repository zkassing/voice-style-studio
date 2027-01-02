# 开口练

一款面向所有想把话说得更清晰、更流畅、更有感染力人群的 **跨平台原生口才与表达训练工具（macOS & Windows）**。

无论是 **学生练说话、演讲、答辩与面试**，**职场人练口才、汇报、复盘与沟通**，还是 **主播与创作者练口播与个人表达**，都可以通过「随机出题 → 开口练习录音 → 本机离线转文字 → 五维表达评分与成长档案」持续进步。

## 核心特性

- **极简专注的开口练习体验**：支持「随便 / 一个词 / 辩题 / 问题」四种出题形式，也可随时输入自定义主题或演讲提纲；引导页与通用设置中可自由选择身份偏好（通用 / 学生 / 职场 / 主播）。
- **高灵敏度原生录音 + 本机离线转写**：采用 macOS CoreAudio / Windows WASAPI 原生音频采集，60fps 对数分贝实时音波响应，全部录音与转写均在本机离线完成，保护个人隐私。
- **五维表达评分与成长曲线**：每次练习自动从「时长完成度、语速流畅度、断句与节奏、感染力与互动、逻辑与内容」五个维度综合打分并给出改进建议；支持 1–5 星主观自评，在「表达档案」中直观查看评分趋势与 AI 深度点评。
- **双平台原生系统设计**：macOS 贴合系统设置双栏玻璃风格；Windows 11 自动启用 Mica/Acrylic 材质与 Fluent Design 风格。

## 本地开发与打包

前置依赖：Node.js 20+、Rust Toolchain、`cmake`。

```bash
npm install
npm run dev                      # 开发模式运行
npm run build -- --bundles app   # macOS 打包 .app
npm run build -- --bundles nsis  # Windows 打包 .exe 安装包
```

## 双平台自动发版

推送 `v*` tag 后，GitHub Actions 自动并行构建 **macOS `.zip`** 和 **Windows `.exe`** 并发布到 GitHub Releases：

```bash
git tag v1.6.0
git push origin v1.6.0
```
