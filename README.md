English | [简体中文](README_zh.md)

# RUSerBox

RUSerBox (`dev.milesarch.ruserbox`) is a Rust-native Android workspace for remote server administration, GPU-accelerated terminal workflows, and an independently deployable Linux Monitor daemon.

The Android application targets ARM64 (`arm64-v8a`) on API 33+ using NativeActivity and Vulkan 1.3. Save SSH machines or use Quick Connect to open a host-key-verified SSH shell or remote Zellij session. Terminal cells render directly into the Vulkan swapchain using GPU-generated multi-channel signed distance fields with bundled Hack Nerd Font Mono and Android system font fallback. Android Keystore protects the encrypted `redb` client repository. [Architecture](docs/ARCHITECTURE.md) · [Build & Release](docs/BUILDING.md)

The companion Linux Monitor (`ruserbox-monitor`) serves authenticated live and historical telemetry over HTTP/JSON and owner-only WebSocket PTY sessions, backed by `redb`. Validate Monitor endpoints against trusted roots with optional SHA-256 leaf certificate pinning. [Monitor API](docs/monitor-api.md) · [Deployment](docs/BUILDING.md#independent-linux-monitor)

[Releases](https://github.com/MilesClem/RUSerBox/releases) · [Specification](docs/SPECIFICATION.md) · [Report](docs/REPORT.md) · [Testing](docs/TESTING.md) · [Security](SECURITY.md) · [AGPL-3.0](LICENSE) · [Third-party licenses](THIRD_PARTY_NOTICES.md)
