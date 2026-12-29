English | [简体中文](README_zh.md)

# RUSerBox

RUSerBox (`dev.milesarch.ruserbox`) is a Rust-native Android workspace for remote server administration, GPU-accelerated terminal workflows, and an independently deployable Linux Monitor daemon.

## Highlights

- **Android ARM64 Native App (`dev.milesarch.ruserbox`)**: Targets `arm64-v8a` on Android 13+ (API 33–36) using NativeActivity, minimal Java platform bridges, and Android Keystore–protected encrypted `redb` storage.
- **Vulkan 1.1–1.3 Adaptive Renderer**: Supports Vulkan 1.1+ devices with automatic three-tier render-pass negotiation — Vulkan 1.3 core Dynamic Rendering, Vulkan 1.1/1.2 `VK_KHR_dynamic_rendering`, and portable Vulkan 1.1 `VkRenderPass` + `VkFramebuffer` fallback — alongside SPIR-V 1.3 shaders, optional `VK_EXT_swapchain_maintenance1` presentation fences, GPU MSDF terminal rendering with bundled Hack Nerd Font Mono + Android system font fallback, and a native Vulkan `egui` overlay.
- **SSH, Zellij, SFTP & Remote Admin**: Host-key-verified SSH shells, remote Zellij session management, SFTP/SAF streaming with `fd`/`ripgrep`/`eza`/`dust`-inspired filtering, SIMD text search/binary probing, POSIX formatting/sorting, and storage deduplication, plus capability-based init-system and `libvirt` management.
- **Release Optimization (Fat LTO + PGO)**: Release builds for both the Android APK and `ruserbox-monitor` enable full Fat LTO (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`) combined with LLVM Profile-Guided Optimization (`-Cprofile-generate` → `llvm-profdata merge` → `-Cprofile-use`), supporting both automated portable-core training and on-device Android profile capture.
- **Independent Linux Monitor (`ruserbox-monitor`)**: Serves authenticated live and historical telemetry over HTTP/JSON and owner-only WebSocket PTY sessions, backed by `redb`, with trusted-root TLS and optional SHA-256 leaf certificate pinning.

## Quick Build & Release

```bash
# Audit sources, manifest, Hack-only font, and dependency closures
python3 scripts/android.py audit
python3 scripts/android.py deps

# Host tests and Android API 33 Clippy check
make test
make check-android

# Verified Debug APK (16 KiB aligned, dev.milesarch.ruserbox)
make apk-debug

# Fat LTO + PGO Release APK (requires signing keystore env vars)
make apk-release

# Fat LTO + PGO Linux Monitor release binary
make monitor
```

[Architecture](docs/ARCHITECTURE.md) · [Build & Release (LTO + PGO)](docs/BUILDING.md) · [Graphics (Vulkan 1.1–1.3)](docs/GRAPHICS.md) · [Monitor API](docs/monitor-api.md) · [Releases](https://github.com/MilesClem/RUSerBox/releases) · [Specification](docs/SPECIFICATION.md) · [Report](docs/REPORT.md) · [Testing](docs/TESTING.md) · [Security](SECURITY.md) · [AGPL-3.0](LICENSE) · [Third-party licenses](THIRD_PARTY_NOTICES.md)
