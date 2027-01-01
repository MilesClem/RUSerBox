[English](README.md) | 简体中文

# RUSerBox

RUSerBox（`dev.milesarch.ruserbox`）是面向 Android ARM64 的 Rust 原生 VPS 远程管理、GPU 加速终端工作区与可独立部署的 Linux Monitor 服务。

## 核心特性

- **Android ARM64 原生应用（`dev.milesarch.ruserbox`）**：面向 `arm64-v8a` 与 Android 13+（`minSdk 33`、`targetSdk 37`、`compile_sdk 37.2`、Build-Tools `37.0.0`、NDK `30.0.16248370`、`cargo-apk2 1.7.1`、Temurin JDK `26`），基于 Rust `1.101.0`（edition 2024，Cargo `resolver = "3"`）、NativeActivity 与 7 个极简 Java 平台桥接类（已移除无障碍朗读桥接开销）。
- **Vulkan 1.1–1.3 自适应渲染管线与顺滑触控交互**：向下兼容 Vulkan 1.1+ 设备，自动按三级策略协商渲染后端——Vulkan 1.3 Core Dynamic Rendering、Vulkan 1.1/1.2 `VK_KHR_dynamic_rendering` 以及纯 Vulkan 1.1 `VkRenderPass` + `VkFramebuffer` 回退路径；全量着色器编译为 SPIR-V 1.3（Vulkan 1.1 目标），支持可选 `VK_EXT_swapchain_maintenance1` presentation fence、原生 Vulkan `egui 0.38.1` 增量纹理补丁上传、精简扁平界面渲染、顺滑触控滚动，以及参考 Termux / foot 设计的终端选区复制交互。
- **GPU MSDF 与 Noto CJK 字重回退字体栈**：唯一内置终端字体 **Hack Nerd Font Mono**，并针对 `egui` UI 与终端 MSDF 双管线配置 Android 系统 **Noto CJK** 回退及显式字重轴（Regular `wght=400` / Bold `wght=700`），底层采用 `harfrust 0.16.2` 与 `skrifa 0.50.0`。
- **SSH、Zellij、SFTP 与远程运维**：支持主机密钥固定的 SSH（`russh 0.67.1`、`russh-sftp 4.0.0`）、远程 Zellij 会话管理、SFTP/SAF 流式传输（集成参考 `fd`/`ripgrep`/`eza`/`dust` 实现的文件过滤、SIMD 文本搜索与二进制探测、POSIX 权限/排序与磁盘去重），以及基于能力探测的服务与 `libvirt` 管理。
- **加固型 `redb 5.0.1` 存储与便携备份**：本地 `client.redb` 采用 Android Keystore 包装密钥 + `ring` AES-256-GCM / HKDF-SHA256 加密与 clean-room `age` v1 口令备份；全项目三套数据库（`client.redb`、`control.redb`、`metrics.redb`）统一实施页缓存上限（4 / 1 / 8 MiB）、打开全页完整性校验 + 15 秒修复超时、符号链接拒绝、全路径 panic 隔离（`Error::Damaged`）、双阶段提交 + 快速修复，以及非阻塞周期性压缩。
- **面向 VPS 的独立 Linux Monitor（`ruserbox-monitor`）**：裁剪虚拟化实例无意义的物理硬件探测（电池、温度/热区、AMD DRM GPU），收敛为精简 Schema v3（CPU、内存、磁盘、Swap、网络、磁盘 I/O、挂载点与网卡）；提供登录失败审计写入防放大限流、30 天历史查询跨度上限、`SIGTERM`/`SIGINT` 优雅停机排空、可信根 TLS / 可选叶证书 SHA-256 固定校验，以及仅限所有者的 WebSocket PTY 会话。
- **Release 构建优化（Fat LTO + PGO）**：Android Release APK 与 `ruserbox-monitor` 均采用全量 Fat LTO（`opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`strip = true`，保留 unwind 以维持存储损坏 panic 隔离）结合 LLVM Profile-Guided Optimization（PGO：`-Cprofile-generate` → `llvm-profdata merge` → `-Cprofile-use`）。

## 快速构建与发布

```bash
# 源码、Manifest、Hack 单字体与依赖闭包审计
python3 scripts/android.py audit
python3 scripts/android.py deps

# 宿主机全量测试与 Android API 33 Clippy 检查
make test
make check-android

# 构建并校验 Debug APK（16 KiB 页对齐、V2+V3 签名，dev.milesarch.ruserbox）
make apk-debug

# 构建 Fat LTO + PGO Release APK（需配置签名 Keystore 环境变量）
make apk-release

# 构建 Fat LTO + PGO Linux Monitor 发布二进制
make monitor
```

[架构](docs/ARCHITECTURE.md) · [构建与发布（LTO + PGO）](docs/BUILDING.md) · [图形管线（Vulkan 1.1–1.3）](docs/GRAPHICS.md) · [存储](docs/STORAGE.md) · [Monitor API](docs/monitor-api.md) · [发布版本](https://github.com/MilesClem/RUSerBox/releases) · [规范](docs/SPECIFICATION.md) · [报告](docs/REPORT.md) · [测试](docs/TESTING.md) · [安全](SECURITY.md) · [AGPL-3.0](LICENSE) · [第三方许可](THIRD_PARTY_NOTICES.md)
