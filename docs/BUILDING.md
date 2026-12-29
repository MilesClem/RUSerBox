# Building and Releasing

## Native Android application (`dev.milesarch.ruserbox`)

Use the pinned Rust toolchain, the Android SDK command-line tools, and Python
3.11 or newer. `app/toolchain.toml` pins the JDK, SDK platforms, build tools,
NDK, and Cargo Android extensions. Set `JAVA_HOME` to the JDK and `ANDROID_HOME`
to the Android SDK. Set `ANDROID_NDK_HOME` if the pinned NDK lives outside the
SDK. Override shader tools with `RUSERBOX_GLSLC` and `RUSERBOX_SPIRV_VAL` if
needed. [Rust pins](../rust-toolchain.toml) · [Android pins](../app/toolchain.toml)

```bash
pins="$(python3 scripts/android.py toolchain compile_sdk ndk_compat_sdk build_tools ndk cargo_apk2 cargo_ndk)"
read -r compile_sdk ndk_compat_sdk build_tools ndk cargo_apk2 cargo_ndk <<< "$pins"
yes | "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" \
  "platforms;android-$compile_sdk" "platforms;android-$ndk_compat_sdk" \
  "build-tools;$build_tools" "ndk;$ndk"
rustup target add aarch64-linux-android
cargo install --locked --version "=$cargo_apk2" cargo-apk2
cargo install --locked --version "=$cargo_ndk" cargo-ndk
cargo fetch --locked --target host-tuple --target aarch64-linux-android

python3 scripts/android.py audit
python3 scripts/android.py deps
python3 scripts/android.py check --offline
python3 scripts/android.py build --profile debug --offline
```

`scripts/android.py` consolidates toolchain resolution, source/branding/font/lockfile
audits, dependency tree verification, `cargo-ndk` API 33 Clippy checks, `cargo-apk2`
packaging, uncompressed `.so` + 16 KiB `zipalign`, `apksigner` V2/V3 signing,
and binary/DEX/JNI/notice verification into a single CLI.

### Android Release Pipeline

Release signing uses environment-provided secrets and never stores keys in git:

- `CARGO_APK_RELEASE_KEYSTORE`: path to the release JKS/PKCS12 keystore
- `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`: keystore password
- `CARGO_APK_RELEASE_KEY_ALIAS` (optional): signing key alias
- `CARGO_APK_RELEASE_KEY_PASSWORD` (optional): key password
- `RUSERBOX_SIGNING_CERT_SHA256` (optional, recommended): expected SHA-256 signing certificate digest for lineage verification

```bash
python3 scripts/android.py build --profile release --offline --out-dir dist
```

This emits in `dist/`:
- `ruserbox-<version>-release-arm64-v8a.apk` (V2+V3 signed, non-debuggable, 16 KiB page aligned, `dev.milesarch.ruserbox`)
- `ruserbox-<version>-release-arm64-v8a.apk.sha256`
- `release-manifest-release.json` (version, ABI, SHA-256, certificate digest, toolchain metadata)

GitHub Actions automates tagged releases via [`.github/workflows/release.yml`](../.github/workflows/release.yml)
using repository secrets `RUSERBOX_KEYSTORE_BASE64`, `RUSERBOX_KEYSTORE_PASSWORD`,
`RUSERBOX_KEY_ALIAS`, `RUSERBOX_KEY_PASSWORD`, and repository variable
`RUSERBOX_SIGNING_CERT_SHA256`. [Verification](TESTING.md)

## Independent Linux Monitor (`ruserbox-monitor`)

Build the Linux binary with the pinned workspace dependencies:

```sh
cargo build --locked --release -p ruserbox-monitor
read -rsp 'Monitor password: ' RUSERBOX_MONITOR_PASSWORD
export RUSERBOX_MONITOR_PASSWORD
target/release/ruserbox-monitor password --data-dir ./monitor-data --password-env RUSERBOX_MONITOR_PASSWORD
unset RUSERBOX_MONITOR_PASSWORD
target/release/ruserbox-monitor serve --data-dir ./monitor-data
```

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
