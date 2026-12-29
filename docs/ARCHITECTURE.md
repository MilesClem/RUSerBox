# Implementation map

The primary workspace builds the ARM64 Android application (`dev.milesarch.ruserbox`),
portable Rust cores, and independent Linux Monitor (`ruserbox-monitor`).
[Specification](SPECIFICATION.md) · [Building](BUILDING.md) · [Current evidence](TESTING.md)

| Source | Responsibility |
| --- | --- |
| `app/src/platform` and `app/java/dev/milesarch/ruserbox` | NativeActivity lifecycle, JNI bridges, system fonts, Keystore, and SAF |
| `app/src/graphics` and `app/shaders` | Shared Vulkan 1.1–1.3 context (Dynamic Rendering / `VkRenderPass`), swapchain, synchronization, GPU MSDF, and native `egui` overlay |
| `app/src/ui` | `egui` application layout, machine form/list, remote file browser/filter, appearance controls, and touch handling |
| `app/src/services` | Saved machine connection resolution, verified SSH operations, SFTP, bounded terminal tabs, Zellij, and remote admin |
| `app/fonts`, `app/res`, `app/assets`, `app/toolchain.toml` | Bundled Hack Nerd Font Mono typeface, Android launcher resources, packaged notices, and pinned SDK/NDK versions |
| `crates/terminal` | Deterministic VT parser, grid, scrollback, selection, SIMD `memmem` search, input encoding, and replies |
| `crates/fonts` | Unified HarfRust and Fontations shaping and outlines, including MSDF edge coloring |
| `crates/ssh` | Transport, host trust, authentication, channels, pooling, and SFTP |
| `crates/storage` | Client `redb` transactions, versioned `rkyv` archives, record AEAD, and clean-room `age` v1 `scrypt` backup envelopes |
| `crates/protocol` | Monitor wire types, capability responses, and version negotiation (`X-RUSerBox-Protocol`, `ruserbox-ticket.`) |
| `crates/remote` | Remote probes and parsers (status, services, libvirt, Zellij) plus `eza`/`fd`/`ripgrep`/`dust`-inspired filesystem and storage helpers |
| `monitor` | Native Linux host collection (`src/native.rs`), authentication, metrics retention, and HTTP/WebSocket service |

Application services mediate SSH bytes and the terminal core. Graphics receives
snapshots and owns the allocations and synchronization for rendering. Storage
receives a key provider instead of owning the Android platform. Monitor has
separate Linux collection and storage lifecycles. [Networking](NETWORKING.md) · [Graphics](GRAPHICS.md) · [Storage](STORAGE.md) · [Monitor](monitor-api.md)

Android touch exploration can focus and activate native navigation controls.
The Rust layout publishes only explicitly marked controls with fixed labels
to an Activity-scoped `AccessibilityNodeProvider`. Activation returns to the
egui event loop and is validated against the current screen generation.
Editable fields, remote text, and terminal output remain outside this tree.
