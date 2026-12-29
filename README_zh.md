[English](README.md) | 简体中文

# RUSerBox

RUSerBox（`dev.milesarch.ruserbox`）是面向 Android ARM64 的 Rust 原生远程服务器管理、GPU 加速终端工作区与可独立部署的 Linux Monitor 服务。

## 核心特性

- **Android ARM64 原生应用（`dev.milesarch.ruserbox`）**：面向 `arm64-v8a` 与 Android 13+（API 33–36），采用 NativeActivity 与精简 Java 平台桥接，通过 Android Keystore 保护本地 `redb` 加密仓库中的主机配置、凭据与主机密钥记录。
- **Vulkan 1.1–1.3 自适应渲染管线**：向下兼容 Vulkan 1.1+ 设备，自动按三级策略协商渲染后端——Vulkan 1.3 Core Dynamic Rendering、Vulkan 1.1/1.2 `VK_KHR_dynamic_rendering` 以及纯 Vulkan 1.1 `VkRenderPass` + `VkFramebuffer` 回退路径；全量着色器编译为 SPIR-V 1.3（Vulkan 1.1 目标），支持可选 `VK_EXT_swapchain_maintenance1` presentation fence、基于内置 Hack Nerd Font Mono 与系统回退字体的 GPU MSDF 终端渲染，以及原生 Vulkan `egui` 界面叠加层。
- **SSH、Zellij、SFTP 与远程运维**：支持主机密钥固定的 SSH Shell、远程 Zellij 会话管理、SFTP/SAF 流式传输（集成参考 `fd`/`ripgrep`/`eza`/`dust` 实现的文件过滤、SIMD 文本搜索与二进制探测、POSIX 权限/排序与磁盘去重），以及基于能力探测的服务与 `libvirt` 管理。
- **Release 构建优化（Fat LTO + PGO）**：Android Release APK 与 `ruserbox-monitor` 均采用全量 Fat LTO（`opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`strip = true`）结合 LLVM Profile-Guided Optimization（PGO：`-Cprofile-generate` → `llvm-profdata merge` → `-Cprofile-use`），同时支持主机可移植核心自动训练与 Android 真机采样 Profile 注入。
- **独立 Linux Monitor（`ruserbox-monitor`）**：通过共享 HTTP/JSON 协议与 `redb` 时序存储提供经认证的实时指标、历史聚合查询与仅限所有者的 WebSocket PTY 会话，支持可信根证书与可选的叶证书 SHA-256 固定校验。

## 快速构建与发布

```bash
# 源码、Manifest、Hack 单字体与依赖闭包审计
python3 scripts/android.py audit
python3 scripts/android.py deps

# 宿主机全量测试与 Android API 33 Clippy 检查
make test
make check-android

# 构建并校验 Debug APK（16 KiB 页对齐，dev.milesarch.ruserbox）
make apk-debug

# 构建 Fat LTO + PGO Release APK（需配置签名 Keystore 环境变量）
make apk-release

# 构建 Fat LTO + PGO Linux Monitor 发布二进制
make monitor
```

[架构](docs/ARCHITECTURE.md) · [构建与发布（LTO + PGO）](docs/BUILDING.md) · [图形管线（Vulkan 1.1–1.3）](docs/GRAPHICS.md) · [Monitor API](docs/monitor-api.md) · [发布版本](https://github.com/MilesClem/RUSerBox/releases) · [规范](docs/SPECIFICATION.md) · [报告](docs/REPORT.md) · [测试](docs/TESTING.md) · [安全](SECURITY.md) · [AGPL-3.0](LICENSE) · [第三方许可](THIRD_PARTY_NOTICES.md)
