[English](README.md) | 简体中文

# RUSerBox

RUSerBox（`dev.milesarch.ruserbox`）是面向 Android ARM64 的 Rust 原生远程服务器管理、GPU 终端工作区与可独立部署的 Linux Monitor 服务。

Android 应用面向 `arm64-v8a` 与 API 33 及以上设备，基于 NativeActivity 与 Vulkan 1.3 构建。支持从已保存主机或快速连接建立经主机密钥验证的 SSH Shell 与远程 Zellij 会话；终端采用内置 Hack Nerd Font Mono 与系统回退字体，通过 GPU 生成距离场直接绘制到 Vulkan 交换链。Android Keystore 保护本地 `redb` 加密仓库中的主机配置、凭据与主机密钥记录。[架构](docs/ARCHITECTURE.md) · [构建与发布](docs/BUILDING.md)

独立 Linux Monitor（`ruserbox-monitor`）通过共享 HTTP/JSON 协议与 `redb` 时序存储提供经认证的实时指标、历史聚合查询与仅限所有者的 WebSocket PTY 会话，支持可信根证书与可选的叶证书 SHA-256 固定校验。[Monitor API](docs/monitor-api.md) · [部署](docs/BUILDING.md#independent-linux-monitor)

[发布版本](https://github.com/MilesClem/RUSerBox/releases) · [规范](docs/SPECIFICATION.md) · [报告](docs/REPORT.md) · [测试](docs/TESTING.md) · [安全](SECURITY.md) · [AGPL-3.0](LICENSE) · [第三方许可](THIRD_PARTY_NOTICES.md)
