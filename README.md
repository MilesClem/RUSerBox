English | [简体中文](README_zh.md)

# RUSerBox

RUSerBox (`dev.milesarch.ruserbox`) is a Rust-native Android workspace for VPS remote administration, GPU-accelerated terminal workflows, and an independently deployable Linux Monitor daemon.

## Highlights

- **Android ARM64 Native App (`dev.milesarch.ruserbox`)**: Targets `arm64-v8a` on Android 13+ (`minSdk 33`, `targetSdk 37`, `compile_sdk 37.2`, Build-Tools `37.0.0`, NDK `30.0.16248370`, `cargo-apk2 1.7.1`, Temurin JDK `26`) built with Rust `1.101.0` (edition 2024, Cargo `resolver = "3"`), NativeActivity, and 7 minimal Java platform bridges (without Android screen-reader/accessibility bridge overhead).
- **Vulkan 1.1–1.3 Adaptive Renderer & Streamlined Touch UI**: Supports Vulkan 1.1+ devices with automatic three-tier render-pass negotiation — Vulkan 1.3 Core Dynamic Rendering, Vulkan 1.1/1.2 `VK_KHR_dynamic_rendering`, and portable Vulkan 1.1 `VkRenderPass` + `VkFramebuffer` fallback — alongside SPIR-V 1.3 shaders, optional `VK_EXT_swapchain_maintenance1` presentation fences, incremental GPU texture patching in the native Vulkan `egui 0.38.1` overlay, simplified flat UI styling, smooth touch scrolling, and Termux/foot-style terminal selection and copy.
- **GPU MSDF & Noto CJK Font Stack**: Bundled **Hack Nerd Font Mono** paired with Android **Noto CJK** fallback using explicit Regular (`wght=400`) and Bold (`wght=700`) weight axes across both `egui` UI and terminal MSDF rendering (`harfrust 0.16.2`, `skrifa 0.50.0`).
- **SSH, Zellij, SFTP & Remote Admin**: Host-key-verified SSH (`russh 0.67.1`, `russh-sftp 4.0.0`), remote Zellij session management, SFTP/SAF streaming with `fd`/`ripgrep`/`eza`/`dust`-inspired filtering, SIMD text search/binary probing, POSIX formatting/sorting, and storage deduplication, plus capability-based init-system and `libvirt` management.
- **Hardened `redb 5.0.1` Storage & Portable Backup**: Android Keystore–wrapped `ring` AES-256-GCM / HKDF-SHA256 encrypted `client.redb` and clean-room `age` v1 passphrase backups; all three databases (`client.redb`, `control.redb`, `metrics.redb`) enforce bounded page caches (4 / 1 / 8 MiB), open-time integrity checks with 15 s repair timeouts, symlink rejection, panic containment (`Error::Damaged`), two-phase commits with quick repair, and non-blocking periodic compaction.
- **VPS-Focused Linux Monitor (`ruserbox-monitor`)**: Pruned non-VPS physical hardware probes (battery, thermal/temperature, AMD DRM GPU) to a lean schema v3 (CPU, memory, disk, swap, network, disk I/O, mounts, interfaces), with rate-limited login-failure audit commits, 30-day query span caps, graceful `SIGTERM`/`SIGINT` drain, trusted-root TLS / optional SHA-256 leaf pinning, and owner-only WebSocket PTY sessions.
- **Release Optimization (Fat LTO + PGO)**: Release builds for both the Android APK and `ruserbox-monitor` enable full Fat LTO (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`, preserving unwind for storage panic containment) combined with LLVM Profile-Guided Optimization (`-Cprofile-generate` → `llvm-profdata merge` → `-Cprofile-use`).

## Quick Build & Release

```bash
# Audit sources, manifest, Hack-only font, and dependency closures
python3 scripts/android.py audit
python3 scripts/android.py deps

# Host tests and Android API 33 Clippy check
make test
make check-android

# Verified Debug APK (16 KiB aligned, V2+V3 signed, dev.milesarch.ruserbox)
make apk-debug

# Fat LTO + PGO Release APK (requires signing keystore env vars)
make apk-release

# Fat LTO + PGO Linux Monitor release binary
make monitor
```

[Architecture](docs/ARCHITECTURE.md) · [Build & Release (LTO + PGO)](docs/BUILDING.md) · [Graphics (Vulkan 1.1–1.3)](docs/GRAPHICS.md) · [Storage](docs/STORAGE.md) · [Monitor API](docs/monitor-api.md) · [Releases](https://github.com/MilesClem/RUSerBox/releases) · [Specification](docs/SPECIFICATION.md) · [Report](docs/REPORT.md) · [Testing](docs/TESTING.md) · [Security](SECURITY.md) · [AGPL-3.0](LICENSE) · [Third-party licenses](THIRD_PARTY_NOTICES.md)
