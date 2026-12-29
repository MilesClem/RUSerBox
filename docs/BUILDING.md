# Building and Releasing

## Native Android application (`dev.milesarch.ruserbox`)

Use the pinned Rust toolchain (`llvm-tools` component required for PGO), the
Android SDK command-line tools, and Python 3.11 or newer. `app/toolchain.toml`
pins the JDK, SDK platforms, build tools, NDK, and Cargo Android extensions.
Set `JAVA_HOME` to the JDK and `ANDROID_HOME` to the Android SDK. Set
`ANDROID_NDK_HOME` if the pinned NDK lives outside the SDK. Override shader
tools with `RUSERBOX_GLSLC` and `RUSERBOX_SPIRV_VAL` if needed.
[Rust pins](../rust-toolchain.toml) · [Android pins](../app/toolchain.toml)

```bash
pins="$(python3 scripts/android.py toolchain compile_sdk ndk_compat_sdk build_tools ndk cargo_apk2 cargo_ndk)"
read -r compile_sdk ndk_compat_sdk build_tools ndk cargo_apk2 cargo_ndk <<< "$pins"
yes | "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" \
  "platforms;android-$compile_sdk" "platforms;android-$ndk_compat_sdk" \
  "build-tools;$build_tools" "ndk;$ndk"
rustup target add aarch64-linux-android
rustup component add llvm-tools
cargo install --locked --version "=$cargo_apk2" cargo-apk2
cargo install --locked --version "=$cargo_ndk" cargo-ndk
cargo fetch --locked --target host-tuple --target aarch64-linux-android

python3 scripts/android.py audit
python3 scripts/android.py deps
python3 scripts/android.py check --offline
python3 scripts/android.py build --profile debug --offline
```

`scripts/android.py` consolidates toolchain resolution, source/branding/font/lockfile
audits, dependency tree verification, `cargo-ndk` API 33 Clippy checks, LLVM PGO
profile training/merging, `cargo-apk2` packaging, uncompressed `.so` + 16 KiB
`zipalign`, `apksigner` V2/V3 signing, and binary/DEX/JNI/notice/Vulkan 1.1+
feature verification into a single CLI.

### Release Optimization: Fat LTO + PGO

`[profile.release]` in the workspace root `Cargo.toml` enables full cross-crate
**Fat LTO** (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`,
keeping stack unwinding enabled so `ruserbox-storage` contains `redb` corruption
panics via `catch_unwind`).

Release builds pair Fat LTO with **LLVM Profile-Guided Optimization (PGO)**:

1. **Automated portable-core PGO (`--pgo auto`, default for release builds)**:
   `python3 scripts/android.py pgo-train` compiles instrumented host workloads
   (`-Cprofile-generate`) covering `ruserbox-terminal`, `ruserbox-fonts`,
   `ruserbox-remote`, `ruserbox-protocol`, `ruserbox-storage` (including
   `storage_bench`), `ruserbox-ssh`, and `ruserbox-monitor`, then merges the
   `.profraw` traces via `llvm-profdata merge` into `target/pgo/ruserbox.profdata`.
   Final release builds inject `-Cprofile-use=<profdata>` into target-specific
   `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` (leaving build scripts and proc-macros
   untouched).
2. **Optional on-device Android PGO capture**:
   ```bash
   # Build an instrumented release APK for an Android ARM64 device
   python3 scripts/android.py build --profile release --pgo instrument --out-dir dist-pgo
   # After exercising the app on device and pulling *.profraw into ./device-profraw/
   python3 scripts/android.py pgo-merge ./device-profraw --out target/pgo/android-device.profdata
   # Build the final Fat LTO + device-PGO Release APK
   python3 scripts/android.py build --profile release --pgo-profile target/pgo/android-device.profdata --out-dir dist
   ```
3. **Disabling PGO (Fat LTO only)**: pass `--pgo off`.

### Android Release Pipeline

Release signing uses environment-provided secrets and never stores keys in git:

- `CARGO_APK_RELEASE_KEYSTORE`: path to the release JKS/PKCS12 keystore
- `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`: keystore password
- `CARGO_APK_RELEASE_KEY_ALIAS` (optional): signing key alias
- `CARGO_APK_RELEASE_KEY_PASSWORD` (optional): key password
- `RUSERBOX_SIGNING_CERT_SHA256` (optional, recommended): expected SHA-256 signing certificate digest for lineage verification
- `RUSERBOX_PGO_PROFILE` (optional): path to a pre-merged `.profdata` file (overrides auto-training)

```bash
python3 scripts/android.py build --profile release --pgo auto --offline --out-dir dist
```

This emits in `dist/`:
- `ruserbox-<version>-release-arm64-v8a.apk` (Fat LTO + PGO, V2+V3 signed, non-debuggable, 16 KiB page aligned, Vulkan 1.1+ feature `0x00401000`, `dev.milesarch.ruserbox`)
- `ruserbox-<version>-release-arm64-v8a.apk.sha256`
- `release-manifest-release.json` (version, ABI, SHA-256, certificate digest, LTO/PGO metadata, Vulkan min version, toolchain pins)

GitHub Actions automates tagged releases via [`.github/workflows/release.yml`](../.github/workflows/release.yml)
using repository secrets `RUSERBOX_KEYSTORE_BASE64`, `RUSERBOX_KEYSTORE_PASSWORD`,
`RUSERBOX_KEY_ALIAS`, `RUSERBOX_KEY_PASSWORD`, and optional repository variables
`RUSERBOX_SIGNING_CERT_SHA256` and `RUSERBOX_PGO_PROFILE_BASE64`. [Verification](TESTING.md)

## Independent Linux Monitor (`ruserbox-monitor`)

Build the Fat LTO + PGO stripped Linux binary with the pinned workspace dependencies:

```sh
python3 scripts/android.py build-monitor --pgo auto --out-dir dist
read -rsp 'Monitor password: ' RUSERBOX_MONITOR_PASSWORD
export RUSERBOX_MONITOR_PASSWORD
dist/ruserbox-monitor-0.1.0-linux-x86_64 password --data-dir ./monitor-data --password-env RUSERBOX_MONITOR_PASSWORD
unset RUSERBOX_MONITOR_PASSWORD
dist/ruserbox-monitor-0.1.0-linux-x86_64 serve --data-dir ./monitor-data
```

For a quick Fat LTO build without PGO, run `python3 scripts/android.py build-monitor --pgo off` or `cargo build --locked --release -p ruserbox-monitor`.

For deployment, both `password` and `serve` accept `--config /path/to/monitor.toml`:

```toml
data_dir = "/var/lib/ruserbox-monitor"
listen = "127.0.0.1:9527"
metrics_days = 30
```

Relative file paths in the TOML resolve from its directory. Explicit CLI flags
override file values. Supply the setup password through the environment variable
named by `--password-env`.

The default address is `127.0.0.1:9527`. A non-loopback listener requires PEM
files (`[tls]` `certificate` and `private_key`, or `--tls-cert` and `--tls-key`).
Run the service as a dedicated unprivileged Linux user. Preserve `control.redb`
and `credentials.key` together in a protected backup; stop the service before
offline password resets or backing up `metrics.redb`. [Monitor API](monitor-api.md)
