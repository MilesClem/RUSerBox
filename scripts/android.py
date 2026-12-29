#!/usr/bin/env python3
"""Unified RUSerBox Android toolchain, source/dependency audit, build, signing, and APK verification CLI."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import xml.etree.ElementTree as ET
from datetime import datetime, timezone
from pathlib import Path
from zipfile import ZIP_STORED, ZipFile

ROOT = Path(__file__).resolve().parent.parent
APP_DIR = ROOT / "app"
TOOLCHAIN_FILE = APP_DIR / "toolchain.toml"
APP_CARGO_TOML = APP_DIR / "Cargo.toml"
MANIFEST_XML = APP_DIR / "AndroidManifest.xml"
RUST_TOOLCHAIN_TOML = ROOT / "rust-toolchain.toml"
CARGO_LOCK = ROOT / "Cargo.lock"

ANDROID_NS = "{http://schemas.android.com/apk/res/android}"
EXPECTED_PACKAGE = "dev.milesarch.ruserbox"
EXPECTED_ACTIVITY = f"{EXPECTED_PACKAGE}.NativeClientActivity"

JAVA_CLASSES = [
    "AppLockPrompt",
    "ClientKeystore",
    "NativeAccessibility",
    "NativeClientActivity",
    "NativeInput",
    "NativeSystemUi",
    "RemoteOperationsService",
    "SafDocuments",
]

REQUIRED_JNI_EXPORTS = [
    "ANativeActivity_onCreate",
    "android_main",
    "Java_dev_milesarch_ruserbox_AppLockPrompt_deliver",
    "Java_dev_milesarch_ruserbox_NativeAccessibility_click",
    "Java_dev_milesarch_ruserbox_NativeAccessibility_stateChanged",
    "Java_dev_milesarch_ruserbox_NativeInput_deliver",
    "Java_dev_milesarch_ruserbox_NativeSystemUi_publishBack",
    "Java_dev_milesarch_ruserbox_NativeSystemUi_publishInsets",
    "Java_dev_milesarch_ruserbox_RemoteOperationsService_nativeEvent",
    "Java_dev_milesarch_ruserbox_RemoteOperationsService_nativeLeaseExists",
    "Java_dev_milesarch_ruserbox_SafDocuments_deliver",
]

REQUIRED_PERMISSIONS = [
    "INTERNET",
    "USE_BIOMETRIC",
    "FOREGROUND_SERVICE",
    "FOREGROUND_SERVICE_SPECIAL_USE",
    "FOREGROUND_SERVICE_DATA_SYNC",
    "POST_NOTIFICATIONS",
]

FORBIDDEN_PERMISSIONS = [
    "READ_EXTERNAL_STORAGE",
    "WRITE_EXTERNAL_STORAGE",
    "MANAGE_EXTERNAL_STORAGE",
]

BANNED_CRATES = [
    "age",
    "egui-ash-renderer",
    "fl_lkc",
    "flutter_rust_bridge",
    "libsqlite3-sys",
    "regex",
    "roxmltree",
    "rusqlite",
    "sbm_native",
    "sbm_parser",
    "server_box_monitor",
]

LEGACY_PATTERNS = [
    (re.compile(r"tech\.lolli\.toolbox", re.IGNORECASE), "legacy package tech.lolli.toolbox"),
    (re.compile(r"lollipopkit", re.IGNORECASE), "legacy brand lollipopkit"),
    (re.compile(r"\blolli\b", re.IGNORECASE), "legacy token lolli"),
    (re.compile(r"server[_-]?box", re.IGNORECASE), "legacy brand ServerBox"),
    (re.compile(r"\bfl_lib\b|\bfl_lkc\b", re.IGNORECASE), "legacy fl_lib reference"),
    (re.compile(r"\bsbm_parser\b|\bsbm_native\b|\bsrvboxm\b|__SBM_|x-sbm-protocol|sbm-ticket", re.IGNORECASE), "legacy sbm/srvbox marker"),
    (re.compile(r"jetbrains", re.IGNORECASE), "removed JetBrains font reference"),
]

ABI_BY_TARGET = {
    "aarch64-linux-android": "arm64-v8a",
}


def require(condition: object, message: str) -> None:
    if not condition:
        raise SystemExit(f"ERROR: {message}")


def capture(*args: object, cwd: Path = ROOT, env: dict[str, str] | None = None) -> str:
    return subprocess.check_output(
        [str(a) for a in args],
        cwd=cwd,
        env=env,
        text=True,
    )


def run(*args: object, cwd: Path = ROOT, env: dict[str, str] | None = None) -> None:
    subprocess.run([str(a) for a in args], cwd=cwd, env=env, check=True)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_toolchain() -> dict[str, str]:
    pins = tomllib.loads(TOOLCHAIN_FILE.read_text(encoding="utf-8"))
    app = tomllib.loads(APP_CARGO_TOML.read_text(encoding="utf-8"))
    rust = tomllib.loads(RUST_TOOLCHAIN_TOML.read_text(encoding="utf-8"))
    android = app["package"]["metadata"]["android"]
    sdk = android["sdk"]
    targets = android["build_targets"]
    require(len(targets) == 1, f"expected single Android target, got {targets!r}")
    target = targets[0]
    require(target in ABI_BY_TARGET, f"unsupported Android target {target}")

    manifest_root = ET.parse(MANIFEST_XML).getroot()
    return {
        "compile_sdk": str(pins["compile_sdk"]),
        "ndk_compat_sdk": str(pins["ndk_compat_sdk"]),
        "build_tools": str(pins["build_tools"]),
        "ndk": str(pins["ndk"]),
        "jdk_distribution": str(pins["jdk_distribution"]),
        "jdk_version": str(pins["jdk_version"]),
        "cargo_apk2": str(pins["cargo_apk2"]),
        "cargo_ndk": str(pins["cargo_ndk"]),
        "rust_channel": str(rust["toolchain"]["channel"]),
        "rust_android_target": target,
        "android_abi": ABI_BY_TARGET[target],
        "min_sdk": str(sdk["min_sdk_version"]),
        "target_sdk": str(sdk["target_sdk_version"]),
        "package": str(android["package"]),
        "cargo_version": str(app["package"]["version"]),
        "manifest_package": str(manifest_root.attrib.get("package", "")),
        "version_code": str(manifest_root.attrib.get(f"{ANDROID_NS}versionCode", "")),
        "version_name": str(manifest_root.attrib.get(f"{ANDROID_NS}versionName", "")),
    }


def resolve_android_env(pins: dict[str, str], offline: bool = False) -> tuple[dict[str, str], Path, Path]:
    android_home_raw = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    require(android_home_raw, "Set ANDROID_HOME to the Android SDK directory")
    sdk = Path(android_home_raw).resolve()
    require(sdk.is_dir(), f"ANDROID_HOME does not exist: {sdk}")

    java_home_raw = os.environ.get("JAVA_HOME")
    if not java_home_raw:
        javac = shutil.which("javac")
        if javac:
            java_home_raw = str(Path(javac).resolve().parent.parent)
    require(java_home_raw, "Set JAVA_HOME to the JDK directory")
    java_home = Path(java_home_raw).resolve()
    require((java_home / "bin" / "javac").is_file(), f"javac not found under JAVA_HOME={java_home}")

    build_tools = sdk / "build-tools" / pins["build_tools"]
    require(build_tools.is_dir(), f"Missing Android build-tools {pins['build_tools']} at {build_tools}")

    ndk_raw = os.environ.get("ANDROID_NDK_HOME") or os.environ.get("ANDROID_NDK_ROOT")
    ndk = Path(ndk_raw).resolve() if ndk_raw else (sdk / "ndk" / pins["ndk"])
    require(ndk.is_dir(), f"Missing Android NDK {pins['ndk']} at {ndk}")

    shader_tools = ndk / "shader-tools" / "linux-x86_64"
    env = os.environ.copy()
    env["ANDROID_HOME"] = str(sdk)
    env["ANDROID_SDK_ROOT"] = str(sdk)
    env["ANDROID_NDK_HOME"] = str(ndk)
    env["ANDROID_NDK_ROOT"] = str(ndk)
    env["JAVA_HOME"] = str(java_home)
    env["RUSERBOX_GLSLC"] = env.get("RUSERBOX_GLSLC") or str(shader_tools / "glslc")
    env["RUSERBOX_SPIRV_VAL"] = env.get("RUSERBOX_SPIRV_VAL") or str(shader_tools / "spirv-val")
    env["PATH"] = f"{java_home / 'bin'}:{build_tools}:{env.get('PATH', '')}"
    if offline:
        env["CARGO_NET_OFFLINE"] = "true"
    return env, build_tools, ndk


def cmd_toolchain(args: argparse.Namespace) -> None:
    pins = load_toolchain()
    if args.json:
        print(json.dumps(pins, indent=2, sort_keys=True))
        return
    if not args.keys:
        for key, value in sorted(pins.items()):
            print(f"{key}={value}")
        return
    values = []
    for key in args.keys:
        require(key in pins, f"unknown toolchain key: {key}")
        values.append(pins[key])
    print(" ".join(values))


def iter_audit_files() -> list[Path]:
    skip_dirs = {".git", "target", "dist", "__pycache__"}
    skip_files = {
        Path("Cargo.lock"),
        Path("scripts/android.py"),
    }
    text_suffixes = {
        ".rs", ".toml", ".md", ".txt", ".xml", ".java", ".yml", ".yaml",
        ".sh", ".py", ".vert", ".frag", ".comp", ".c", ".h", ".json", "",
    }
    files: list[Path] = []
    for root, dirs, names in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d not in skip_dirs)
        for name in sorted(names):
            path = Path(root) / name
            rel = path.relative_to(ROOT)
            if rel in skip_files:
                continue
            if path.suffix.lower() not in text_suffixes:
                continue
            if path.is_symlink():
                continue
            files.append(path)
    return files


def cmd_audit(_args: argparse.Namespace) -> None:
    pins = load_toolchain()
    failures: list[str] = []

    # 1. Legacy file extensions
    for pattern in ("*.dart", "*.dart.txt", "pubspec.yaml", "pubspec.lock"):
        matches = list(ROOT.rglob(pattern))
        if matches:
            failures.append(f"Forbidden legacy files present: {[str(m.relative_to(ROOT)) for m in matches]}")

    # 2. Android package & version parity
    if pins["package"] != EXPECTED_PACKAGE:
        failures.append(f"app/Cargo.toml package={pins['package']!r}, expected {EXPECTED_PACKAGE!r}")
    if pins["manifest_package"] != EXPECTED_PACKAGE:
        failures.append(f"app/AndroidManifest.xml package={pins['manifest_package']!r}, expected {EXPECTED_PACKAGE!r}")
    if pins["version_name"] != pins["cargo_version"]:
        failures.append(
            f"Version mismatch: app/AndroidManifest.xml versionName={pins['version_name']!r} "
            f"!= app/Cargo.toml version={pins['cargo_version']!r}"
        )
    if not pins["version_code"].isdigit() or int(pins["version_code"]) <= 0:
        failures.append(f"Invalid android:versionCode={pins['version_code']!r}")

    manifest_text = MANIFEST_XML.read_text(encoding="utf-8")
    for expected_attr in [
        'android:allowBackup="false"',
        'android:extractNativeLibs="false"',
        'android:usesCleartextTraffic="false"',
        f'android:minSdkVersion="{pins["min_sdk"]}"',
        f'android:targetSdkVersion="{pins["target_sdk"]}"',
    ]:
        if expected_attr not in manifest_text:
            failures.append(f"app/AndroidManifest.xml missing {expected_attr}")

    # 3. Java package & directory structure
    java_dir = APP_DIR / "java" / Path(*EXPECTED_PACKAGE.split("."))
    for cls in JAVA_CLASSES:
        java_file = java_dir / f"{cls}.java"
        if not java_file.is_file():
            failures.append(f"Missing Java bridge source {java_file.relative_to(ROOT)}")
        else:
            first_line = java_file.read_text(encoding="utf-8").splitlines()[0].strip()
            if first_line != f"package {EXPECTED_PACKAGE};":
                failures.append(f"{java_file.relative_to(ROOT)} has unexpected package line: {first_line!r}")

    # 4. Hack-only font & notice verification
    hack_font = APP_DIR / "fonts" / "HackNerdFontMono-Regular.ttf"
    hack_license = APP_DIR / "fonts" / "Hack-Nerd-Font-LICENSE.txt"
    apk_hack_notice = APP_DIR / "assets" / "notices" / "Hack-Nerd-Font-LICENSE.txt"
    gruvbox_notice = APP_DIR / "assets" / "notices" / "Gruvbox-NOTICE.txt"
    for req_file in [hack_font, hack_license, apk_hack_notice, gruvbox_notice]:
        if not req_file.is_file():
            failures.append(f"Missing required font/notice file: {req_file.relative_to(ROOT)}")
    if hack_license.is_file() and apk_hack_notice.is_file():
        if hack_license.read_bytes() != apk_hack_notice.read_bytes():
            failures.append("APK Hack notice differs from app/fonts/Hack-Nerd-Font-LICENSE.txt")

    for font_file in APP_DIR.rglob("*.ttf"):
        if font_file.name != "HackNerdFontMono-Regular.ttf":
            failures.append(f"Unexpected bundled font file: {font_file.relative_to(ROOT)}")

    # 5. Legacy / ServerBox / JetBrains text scan
    for path in iter_audit_files():
        rel = path.relative_to(ROOT)
        try:
            content = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for regex, label in LEGACY_PATTERNS:
            for lineno, line in enumerate(content.splitlines(), 1):
                if regex.search(line):
                    failures.append(f"{rel}:{lineno}: {label}: {line.strip()[:120]}")

    # 6. Lockfile banned crate scan
    lock_names = set(re.findall(r'^name = "([^"]+)"', CARGO_LOCK.read_text(encoding="utf-8"), re.M))
    banned_found = sorted(lock_names.intersection(BANNED_CRATES))
    if banned_found:
        failures.append(f"Banned/removed crates still present in Cargo.lock: {', '.join(banned_found)}")

    if failures:
        for item in failures:
            print(f"AUDIT FAIL: {item}", file=sys.stderr)
        raise SystemExit(f"Audit failed with {len(failures)} issue(s)")

    print(
        f"Audit passed: package={EXPECTED_PACKAGE}, version={pins['version_name']} ({pins['version_code']}), "
        f"Hack-only terminal font verified, 0 legacy/banned references."
    )


def duplicate_crate_versions(tree_output: str) -> dict[str, list[str]]:
    versions: dict[str, set[str]] = {}
    for line in tree_output.splitlines():
        match = re.match(r"^([A-Za-z0-9_-]+) v([^\s]+)", line.strip())
        if match:
            versions.setdefault(match.group(1), set()).add(match.group(2))
    return {name: sorted(vers) for name, vers in sorted(versions.items()) if len(vers) > 1}


def cmd_deps(args: argparse.Namespace) -> None:
    pins = load_toolchain()
    target = pins["rust_android_target"]
    lock_packages = len(re.findall(r'^name = "', CARGO_LOCK.read_text(encoding="utf-8"), re.M))

    host_norm = capture("cargo", "tree", "--locked", "--workspace", "-e", "normal", "--prefix", "none")
    host_dups = duplicate_crate_versions(capture("cargo", "tree", "--locked", "-d", "--workspace", "--prefix", "none"))
    android_norm = capture(
        "cargo", "tree", "--locked", "-p", "ruserbox", "--target", target, "-e", "normal", "--prefix", "none"
    )
    android_dups = duplicate_crate_versions(
        capture("cargo", "tree", "--locked", "-d", "-p", "ruserbox", "--target", target, "-e", "normal", "--prefix", "none")
    )

    host_count = len({line.split()[0] + "@" + line.split()[1] for line in host_norm.splitlines() if " v" in line})
    android_count = len({line.split()[0] + "@" + line.split()[1] for line in android_norm.splitlines() if " v" in line})

    for forbidden in ["harfrust", "skrifa", "read-fonts", "font-types"]:
        require(
            forbidden not in android_dups,
            f"Font stack duplicate detected on Android for {forbidden}: {android_dups.get(forbidden)}",
        )
    if "getrandom" in android_dups:
        require(
            not any(v.startswith("0.3.") for v in android_dups["getrandom"]),
            f"Unexpected getrandom 0.3 in Android closure: {android_dups['getrandom']}",
        )
    for banned in BANNED_CRATES:
        require(
            not re.search(rf"^{re.escape(banned)} v", host_norm, re.M)
            and not re.search(rf"^{re.escape(banned)} v", android_norm, re.M),
            f"Banned crate {banned} found in dependency closure",
        )

    report = {
        "lockfile_packages": lock_packages,
        "host_normal_packages": host_count,
        "android_normal_packages": android_count,
        "host_duplicates": host_dups,
        "android_duplicates": android_dups,
    }
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(f"Cargo.lock packages:         {lock_packages}")
        print(f"Host workspace closure:      {host_count} ({len(host_dups)} duplicate crate names)")
        print(f"Android ({target}) closure: {android_count} ({len(android_dups)} duplicate crate names)")
        if host_dups:
            print("Host duplicates:")
            for name, vers in host_dups.items():
                print(f"  - {name}: {', '.join(vers)}")
        if android_dups:
            print("Android duplicates:")
            for name, vers in android_dups.items():
                print(f"  - {name}: {', '.join(vers)}")


def cmd_check(args: argparse.Namespace) -> None:
    pins = load_toolchain()
    env, _, _ = resolve_android_env(pins, offline=args.offline)
    run(
        "cargo", "ndk",
        "-t", pins["android_abi"],
        "--platform", pins["min_sdk"],
        "clippy", "--locked",
        "--manifest-path", str(APP_CARGO_TOML),
        "--", "-D", "warnings",
        env=env,
    )
    print(f"Android clippy check passed for {pins['android_abi']} (API {pins['min_sdk']}).")


def verify_apk(
    apk: Path,
    *,
    release: bool = False,
    expected_cert_sha256: str | None = None,
) -> dict[str, object]:
    require(apk.is_file(), f"APK not found: {apk}")
    pins = load_toolchain()
    env, build_tools, ndk = resolve_android_env(pins)
    readelf_matches = list(ndk.glob("toolchains/llvm/prebuilt/*/bin/llvm-readelf"))
    require(len(readelf_matches) == 1, f"Could not locate llvm-readelf under {ndk}")
    readelf = readelf_matches[0]

    # 1. Signature verification & certificate lineage
    sig_out = capture(build_tools / "apksigner", "verify", "--verbose", "--print-certs", apk, env=env)
    cert_match = re.search(r"Signer #1 certificate SHA-256 digest:\s*([0-9a-fA-F]{64})", sig_out)
    require(cert_match, "Could not read Signer #1 SHA-256 certificate digest from apksigner")
    cert_sha256 = cert_match.group(1).lower()

    if release:
        require(
            "Verified using v3 scheme (APK Signature Scheme v3): true" in sig_out,
            "Release APK must pass APK Signature Scheme v3",
        )
        require(
            "Verified using v1 scheme (JAR signing): false" in sig_out,
            "Release APK should not carry legacy v1 JAR signing",
        )
        require(
            "CN=Android Debug" not in sig_out,
            "Release APK must not be signed with an Android Debug certificate",
        )

    expected = (expected_cert_sha256 or os.environ.get("RUSERBOX_SIGNING_CERT_SHA256") or "").strip().lower().replace(":", "")
    if expected:
        require(
            cert_sha256 == expected,
            f"Signing certificate lineage mismatch: got {cert_sha256}, expected {expected}",
        )

    # 2. 16 KiB page alignment verification
    run(build_tools / "zipalign", "-c", "-P", "16", "4", apk, env=env)

    # 3. Manifest & badging checks
    aapt2 = build_tools / "aapt2"
    badging = capture(aapt2, "dump", "badging", apk, env=env)
    pkg_match = re.search(
        rf"^package: name='{re.escape(EXPECTED_PACKAGE)}' versionCode='(\d+)' versionName='([^']+)'",
        badging,
        re.M,
    )
    require(pkg_match, f"Unexpected APK package/version in badging; expected {EXPECTED_PACKAGE}")
    require(
        pkg_match.group(1) == pins["version_code"],
        f"APK versionCode={pkg_match.group(1)} != manifest {pins['version_code']}",
    )
    require(
        pkg_match.group(2) == pins["version_name"],
        f"APK versionName={pkg_match.group(2)} != manifest {pins['version_name']}",
    )
    require(f"native-code: '{pins['android_abi']}'" in badging, f"Expected native ABI {pins['android_abi']}")
    require(f"launchable-activity: name='{EXPECTED_ACTIVITY}'" in badging, f"Unexpected launcher activity (expected {EXPECTED_ACTIVITY})")
    for permission in REQUIRED_PERMISSIONS:
        require(
            f"uses-permission: name='android.permission.{permission}'" in badging,
            f"Missing android.permission.{permission}",
        )
    require(
        re.search(r"^\s*uses-feature: name='android\.hardware\.vulkan\.version' version='4198400'$", badging, re.M),
        "Missing required Vulkan 1.1+ hardware feature (0x00401000)",
    )

    manifest = capture(aapt2, "dump", "xmltree", "--file", "AndroidManifest.xml", apk, env=env)
    require(".RemoteOperationsService" in manifest, "Missing RemoteOperationsService declaration")
    for field, value in [
        ("minSdkVersion", pins["min_sdk"]),
        ("targetSdkVersion", pins["target_sdk"]),
        ("allowBackup", "false"),
        ("extractNativeLibs", "false"),
        ("usesCleartextTraffic", "false"),
    ]:
        require(
            re.search(rf"android:{field}\(0x[\da-f]+\)={value}$", manifest, re.M),
            f"Incorrect or missing android:{field}={value} in binary manifest",
        )
    if release:
        require(
            not re.search(r"android:debuggable\(0x[\da-f]+\)=true$", manifest, re.M),
            "Release APK must not have android:debuggable=true",
        )
    for permission in FORBIDDEN_PERMISSIONS:
        require(f"android.permission.{permission}" not in manifest, f"Forbidden storage permission {permission} present")

    # 4. ZIP, notices, DEX, and ELF checks
    with ZipFile(apk) as archive, tempfile.TemporaryDirectory() as temp:
        members = archive.namelist()
        require(len(members) == len(set(members)), "Duplicate entries in APK archive")
        for member in members:
            require("jetbrains" not in member.lower(), f"Removed JetBrains asset found in APK: {member}")

        for archived_notice, source_notice in [
            ("assets/notices/Hack-Nerd-Font-LICENSE.txt", APP_DIR / "fonts" / "Hack-Nerd-Font-LICENSE.txt"),
            ("assets/notices/Gruvbox-NOTICE.txt", APP_DIR / "assets" / "notices" / "Gruvbox-NOTICE.txt"),
        ]:
            require(archived_notice in members, f"Missing APK notice {archived_notice}")
            require(
                archive.read(archived_notice) == source_notice.read_bytes(),
                f"APK notice {archived_notice} differs from {source_notice.relative_to(ROOT)}",
            )

        require("classes.dex" in members, "Missing classes.dex")
        dex_path = Path(temp) / "classes.dex"
        dex_path.write_bytes(archive.read("classes.dex"))
        dex_dump = capture(build_tools / "dexdump", dex_path, env=env)
        require("Ltech/lolli/toolbox/" not in dex_dump, "Legacy tech.lolli.toolbox class found in DEX")
        dex_prefix = "/".join(EXPECTED_PACKAGE.split("."))
        for java_class in JAVA_CLASSES:
            require(f"'L{dex_prefix}/{java_class};'" in dex_dump, f"Missing {java_class} in classes.dex")

        libraries = [name for name in members if name.endswith(".so")]
        entry = f"lib/{pins['android_abi']}/libruserbox.so"
        require(entry in libraries, f"Missing NativeActivity shared library {entry}")
        for name in libraries:
            require(
                re.fullmatch(rf"lib/{re.escape(pins['android_abi'])}/[^/]+\.so", name),
                f"Unexpected native library path {name}",
            )
            info = archive.getinfo(name)
            require(
                info.compress_type == ZIP_STORED,
                f"{name} must be stored uncompressed (ZIP_STORED) for extractNativeLibs=false",
            )
            lib_path = Path(temp) / "library.so"
            lib_path.write_bytes(archive.read(name))
            header = capture(readelf, "-h", lib_path, env=env)
            require(re.search(r"Machine:\s+AArch64\b", header), f"{name} is not AArch64 ELF")
            segments = [
                line.split()
                for line in capture(readelf, "-lW", lib_path, env=env).splitlines()
                if line.split()[:1] == ["LOAD"]
            ]
            require(segments, f"No ELF LOAD segments found in {name}")
            for segment in segments:
                offset, vaddr, alignment = (int(segment[i], 16) for i in (1, 2, -1))
                require(
                    alignment >= 16384 and (vaddr - offset) % 16384 == 0,
                    f"ELF LOAD segment fails 16 KiB alignment in {name}",
                )
            if name == entry:
                symbols = capture(readelf, "--dyn-syms", "-W", lib_path, env=env)
                require("Java_tech_lolli_toolbox_" not in symbols, "Legacy JNI export found in libruserbox.so")
                for symbol in REQUIRED_JNI_EXPORTS:
                    require(
                        re.search(rf"GLOBAL\s+DEFAULT\s+\d+\s+{re.escape(symbol)}$", symbols, re.M),
                        f"Missing required JNI/NativeActivity symbol {symbol}",
                    )

    summary = {
        "apk": str(apk),
        "package": EXPECTED_PACKAGE,
        "version_name": pins["version_name"],
        "version_code": int(pins["version_code"]),
        "abi": pins["android_abi"],
        "min_sdk": int(pins["min_sdk"]),
        "target_sdk": int(pins["target_sdk"]),
        "release": release,
        "sha256": sha256_file(apk),
        "size_bytes": apk.stat().st_size,
        "signing_cert_sha256": cert_sha256,
        "native_libraries": len(libraries),
    }
    print(
        f"Verified {apk} ({EXPECTED_PACKAGE} {pins['version_name']} / {pins['version_code']}, "
        f"cert={cert_sha256[:16]}…, {len(libraries)} {pins['android_abi']} libs, 16 KiB aligned)"
    )
    return summary


def cmd_verify(args: argparse.Namespace) -> None:
    verify_apk(
        args.apk,
        release=args.release,
        expected_cert_sha256=args.expected_cert_sha256,
    )


def repack_and_sign_apk(
    source_apk: Path,
    output_apk: Path,
    build_tools: Path,
    env: dict[str, str],
    *,
    keystore: str,
    keystore_pass: str,
    key_alias: str | None,
    key_pass: str | None,
    release: bool,
) -> None:
    """Re-store native .so uncompressed, zipalign to 16 KiB pages, and sign via apksigner V2+V3."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        unaligned = tmp_dir / "unaligned.apk"
        aligned = tmp_dir / "aligned.apk"

        with ZipFile(source_apk, "r") as zin, ZipFile(unaligned, "w") as zout:
            for item in zin.infolist():
                if item.filename.startswith("META-INF/") and (
                    item.filename.endswith((".SF", ".RSA", ".DSA", ".EC", ".MF"))
                ):
                    continue
                data = zin.read(item.filename)
                if item.filename.endswith(".so") or item.filename == "resources.arsc":
                    info = item
                    info.compress_type = ZIP_STORED
                    zout.writestr(info, data, compress_type=ZIP_STORED)
                else:
                    zout.writestr(item, data)

        run(build_tools / "zipalign", "-f", "-P", "16", "4", unaligned, aligned, env=env)

        sign_cmd: list[object] = [
            build_tools / "apksigner", "sign",
            "--ks", keystore,
            "--ks-pass", f"pass:{keystore_pass}",
            "--v1-signing-enabled", "false",
            "--v2-signing-enabled", "true",
            "--v3-signing-enabled", "true",
            "--out", output_apk,
        ]
        if key_alias:
            sign_cmd.extend(["--ks-key-alias", key_alias])
        if key_pass:
            sign_cmd.extend(["--key-pass", f"pass:{key_pass}"])
        sign_cmd.append(aligned)
        run(*sign_cmd, env=env)
        if release:
            idsig = output_apk.with_suffix(output_apk.suffix + ".idsig")
            if idsig.exists():
                idsig.unlink()


def ensure_debug_keystore() -> tuple[str, str, str, str]:
    debug_ks = Path.home() / ".android" / "debug.keystore"
    if not debug_ks.is_file():
        debug_ks.parent.mkdir(parents=True, exist_ok=True)
        run(
            "keytool", "-genkeypair", "-v",
            "-keystore", debug_ks,
            "-storepass", "android",
            "-alias", "androiddebugkey",
            "-keypass", "android",
            "-keyalg", "RSA",
            "-keysize", "2048",
            "-validity", "10000",
            "-dname", "CN=Android Debug,O=Android,C=US",
        )
    return str(debug_ks), "android", "androiddebugkey", "android"


def host_target_triple() -> str:
    out = capture("rustc", "-vV")
    match = re.search(r"^host:\s+(\S+)$", out, re.M)
    require(match, "Could not determine rustc host target triple")
    return match.group(1)


def find_llvm_profdata(ndk: Path | None = None) -> Path:
    explicit = os.environ.get("RUSERBOX_LLVM_PROFDATA")
    if explicit:
        path = Path(explicit).resolve()
        require(path.is_file(), f"RUSERBOX_LLVM_PROFDATA does not exist: {path}")
        return path

    sysroot = Path(capture("rustc", "--print", "sysroot").strip())
    for candidate in sorted(sysroot.glob("lib/rustlib/*/bin/llvm-profdata")):
        if candidate.is_file():
            return candidate

    which = shutil.which("llvm-profdata")
    if which:
        return Path(which).resolve()

    if ndk and ndk.is_dir():
        for candidate in sorted(ndk.glob("toolchains/llvm/prebuilt/*/bin/llvm-profdata")):
            if candidate.is_file():
                return candidate

    raise SystemExit(
        "ERROR: llvm-profdata not found. Install rustup's llvm-tools component "
        "(`rustup component add llvm-tools`) or set RUSERBOX_LLVM_PROFDATA."
    )


def target_rustflags_var(triple: str) -> str:
    return f"CARGO_TARGET_{triple.upper().replace('-', '_')}_RUSTFLAGS"


def append_target_rustflags(env: dict[str, str], triple: str, extra: list[str]) -> None:
    var = target_rustflags_var(triple)
    existing = env.get(var, "").strip()
    joined = " ".join(extra)
    env[var] = f"{existing} {joined}".strip() if existing else joined


def merge_pgo_profiles(inputs: list[Path], output: Path, *, ndk: Path | None = None) -> Path:
    profdata_tool = find_llvm_profdata(ndk)
    raw_files: list[Path] = []
    for item in inputs:
        if item.is_dir():
            raw_files.extend(sorted(item.rglob("*.profraw")))
        elif item.is_file():
            raw_files.append(item)
    require(raw_files, f"No .profraw files found in {[str(p) for p in inputs]}")
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    run(profdata_tool, "merge", "-o", output, *raw_files)
    return output


def train_pgo_profile(
    output: Path,
    *,
    offline: bool = False,
    ndk: Path | None = None,
) -> Path:
    """Collect a deterministic host PGO profile across portable workspace crates & Monitor."""
    host = host_target_triple()
    profdata_tool = find_llvm_profdata(ndk)
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    if offline:
        env["CARGO_NET_OFFLINE"] = "true"

    with tempfile.TemporaryDirectory(prefix="ruserbox-pgo-") as raw_tmp:
        raw_dir = Path(raw_tmp)
        train_env = env.copy()
        append_target_rustflags(train_env, host, [f"-Cprofile-generate={raw_dir}"])
        train_env["LLVM_PROFILE_FILE"] = str(raw_dir / "ruserbox-%p-%m.profraw")
        # Exercise hot portable paths: VT parser/reflow/SIMD search, HarfRust/Fontations/MSDF,
        # remote parsers/fd/eza/dust/ripgrep helpers, protocol, redb/rkyv/AEAD/backup, SSH, Monitor.
        run(
            "cargo", "test", "--locked", "--release",
            "--target", host,
            "-p", "ruserbox-terminal",
            "-p", "ruserbox-fonts",
            "-p", "ruserbox-remote",
            "-p", "ruserbox-protocol",
            "-p", "ruserbox-storage",
            "-p", "ruserbox-ssh",
            "-p", "ruserbox-monitor",
            "--lib",
            env=train_env,
        )
        run(
            "cargo", "run", "--locked", "--release",
            "--target", host,
            "-p", "ruserbox-storage",
            "--example", "storage_bench",
            env=train_env,
        )
        raw_files = sorted(raw_dir.glob("*.profraw"))
        require(raw_files, "PGO training produced no .profraw files")
        run(profdata_tool, "merge", "-o", output, *raw_files)

    digest = sha256_file(output)
    print(f"PGO profile ready: {output} ({output.stat().st_size} bytes, sha256={digest[:16]}…)")
    return output


def cmd_pgo_train(args: argparse.Namespace) -> None:
    meta = json.loads(capture("cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"))
    out = args.out or (Path(meta["target_directory"]) / "pgo" / "ruserbox.profdata")
    train_pgo_profile(out, offline=args.offline)


def cmd_pgo_merge(args: argparse.Namespace) -> None:
    out = merge_pgo_profiles(args.inputs, args.out)
    digest = sha256_file(out)
    print(f"Merged PGO profile: {out} ({out.stat().st_size} bytes, sha256={digest[:16]}…)")


def resolve_pgo_profile(
    mode: str,
    explicit_profile: Path | None,
    *,
    target_dir: Path,
    retrain: bool,
    offline: bool,
    ndk: Path | None = None,
) -> tuple[str, Path | None]:
    if mode == "off":
        return "off", None
    if mode == "instrument":
        return "instrument", None

    env_profile = os.environ.get("RUSERBOX_PGO_PROFILE")
    chosen = explicit_profile or (Path(env_profile) if env_profile else None)
    if chosen is not None:
        chosen = chosen.resolve()
        require(chosen.is_file(), f"PGO profile not found: {chosen}")
        return "use", chosen

    default_profile = target_dir / "pgo" / "ruserbox.profdata"
    if retrain or not default_profile.is_file():
        train_pgo_profile(default_profile, offline=offline, ndk=ndk)
    return "use", default_profile.resolve()


def cmd_build(args: argparse.Namespace) -> None:
    pins = load_toolchain()
    release = args.profile == "release"
    pgo_mode = args.pgo if args.pgo is not None else ("auto" if release else "off")
    if not release and pgo_mode != "off":
        raise SystemExit("ERROR: PGO requires --profile release")

    if release:
        cmd_audit(argparse.Namespace())
        keystore = os.environ.get("CARGO_APK_RELEASE_KEYSTORE")
        keystore_pass = os.environ.get("CARGO_APK_RELEASE_KEYSTORE_PASSWORD")
        key_alias = os.environ.get("CARGO_APK_RELEASE_KEY_ALIAS")
        key_pass = os.environ.get("CARGO_APK_RELEASE_KEY_PASSWORD")
        require(keystore, "Set CARGO_APK_RELEASE_KEYSTORE for release builds")
        require(keystore_pass, "Set CARGO_APK_RELEASE_KEYSTORE_PASSWORD for release builds")
    else:
        keystore, keystore_pass, key_alias, key_pass = ensure_debug_keystore()

    env, build_tools, ndk = resolve_android_env(pins, offline=args.offline)
    meta = json.loads(capture("cargo", "metadata", "--locked", "--format-version", "1", "--no-deps", env=env))
    target_dir = Path(meta["target_directory"])

    pgo_state = "off"
    pgo_profile: Path | None = None
    if release:
        pgo_state, pgo_profile = resolve_pgo_profile(
            pgo_mode,
            args.pgo_profile,
            target_dir=target_dir,
            retrain=args.pgo_retrain,
            offline=args.offline,
            ndk=ndk,
        )
        android_target = pins["rust_android_target"]
        if pgo_state == "use" and pgo_profile is not None:
            append_target_rustflags(
                env,
                android_target,
                [f"-Cprofile-use={pgo_profile}", "-Cllvm-args=-pgo-warn-missing-function"],
            )
        elif pgo_state == "instrument":
            append_target_rustflags(
                env,
                android_target,
                [f"-Cprofile-generate={args.pgo_device_dir}"],
            )

    build_args = ["cargo", "apk2", "build", "--lib"]
    if release:
        build_args.append("--release")

    sdk_real = Path(env["ANDROID_HOME"]).resolve()
    with tempfile.TemporaryDirectory() as sdk_view_raw:
        sdk_view = Path(sdk_view_raw)
        (sdk_view / "build-tools").mkdir()
        (sdk_view / "build-tools" / pins["build_tools"]).symlink_to(sdk_real / "build-tools" / pins["build_tools"])
        (sdk_view / "platforms").symlink_to(sdk_real / "platforms")
        scoped_env = env.copy()
        scoped_env["ANDROID_HOME"] = str(sdk_view)
        scoped_env["ANDROID_SDK_ROOT"] = str(sdk_view)
        run(*build_args, cwd=APP_DIR, env=scoped_env)

    raw_apk = target_dir / args.profile / "apk" / "ruserbox.apk"
    require(raw_apk.is_file(), f"cargo-apk2 did not produce expected APK at {raw_apk}")

    out_dir = Path(args.out_dir).resolve() if args.out_dir else (ROOT / "dist")
    out_dir.mkdir(parents=True, exist_ok=True)
    suffix = "-pgo-instrumented" if pgo_state == "instrument" else ""
    final_apk = out_dir / f"ruserbox-{pins['version_name']}-{args.profile}{suffix}-{pins['android_abi']}.apk"

    repack_and_sign_apk(
        raw_apk,
        final_apk,
        build_tools,
        env,
        keystore=keystore,
        keystore_pass=keystore_pass,
        key_alias=key_alias,
        key_pass=key_pass,
        release=release,
    )
    summary = verify_apk(
        final_apk,
        release=release,
        expected_cert_sha256=args.expected_cert_sha256,
    )

    sha_path = final_apk.with_name(final_apk.name + ".sha256")
    sha_path.write_text(f"{summary['sha256']}  {final_apk.name}\n", encoding="utf-8")

    optimization: dict[str, object] = {
        "lto": "fat" if release else "off",
        "pgo": pgo_state,
    }
    if pgo_profile is not None:
        optimization["pgo_profile_sha256"] = sha256_file(pgo_profile)

    manifest_path = out_dir / f"release-manifest-{args.profile}.json"
    manifest = {
        **summary,
        "artifact": final_apk.name,
        "checksum_file": sha_path.name,
        "built_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "optimization": optimization,
        "vulkan_min_version": "1.1",
        "toolchain": {
            "rust": pins["rust_channel"],
            "ndk": pins["ndk"],
            "build_tools": pins["build_tools"],
            "compile_sdk": int(pins["compile_sdk"]),
        },
    }
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Artifact: {final_apk}")
    print(f"Checksum: {sha_path}")
    print(f"Manifest: {manifest_path}")


def cmd_build_monitor(args: argparse.Namespace) -> None:
    pins = load_toolchain()
    host = host_target_triple()
    env = os.environ.copy()
    if args.offline:
        env["CARGO_NET_OFFLINE"] = "true"
    meta = json.loads(capture("cargo", "metadata", "--locked", "--format-version", "1", "--no-deps", env=env))
    target_dir = Path(meta["target_directory"])

    pgo_state, pgo_profile = resolve_pgo_profile(
        args.pgo,
        args.pgo_profile,
        target_dir=target_dir,
        retrain=args.pgo_retrain,
        offline=args.offline,
    )
    if pgo_state == "use" and pgo_profile is not None:
        append_target_rustflags(
            env,
            host,
            [f"-Cprofile-use={pgo_profile}", "-Cllvm-args=-pgo-warn-missing-function"],
        )

    run(
        "cargo", "build", "--locked", "--release",
        "--target", host,
        "-p", "ruserbox-monitor",
        env=env,
    )
    built = target_dir / host / "release" / "ruserbox-monitor"
    require(built.is_file(), f"Missing built Monitor binary at {built}")

    arch = host.split("-")[0]
    out_dir = Path(args.out_dir).resolve() if args.out_dir else (ROOT / "dist")
    out_dir.mkdir(parents=True, exist_ok=True)
    out_bin = out_dir / f"ruserbox-monitor-{pins['cargo_version']}-linux-{arch}"
    shutil.copy2(built, out_bin)
    out_bin.chmod(0o755)
    digest = sha256_file(out_bin)
    sha_path = out_bin.with_name(out_bin.name + ".sha256")
    sha_path.write_text(f"{digest}  {out_bin.name}\n", encoding="utf-8")

    optimization: dict[str, object] = {"lto": "fat", "pgo": pgo_state}
    if pgo_profile is not None:
        optimization["pgo_profile_sha256"] = sha256_file(pgo_profile)
    manifest_path = out_dir / "monitor-manifest-release.json"
    manifest = {
        "artifact": out_bin.name,
        "checksum_file": sha_path.name,
        "version": pins["cargo_version"],
        "target": host,
        "sha256": digest,
        "size_bytes": out_bin.stat().st_size,
        "optimization": optimization,
        "built_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "rust": pins["rust_channel"],
    }
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Monitor:  {out_bin} ({out_bin.stat().st_size} bytes, lto=fat, pgo={pgo_state})")
    print(f"Checksum: {sha_path}")
    print(f"Manifest: {manifest_path}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p_tc = sub.add_parser("toolchain", help="Print pinned Android/Rust toolchain values")
    p_tc.add_argument("--json", action="store_true", help="Emit all pins as JSON")
    p_tc.add_argument("keys", nargs="*", help="Specific keys to print space-separated")
    p_tc.set_defaults(func=cmd_toolchain)

    p_audit = sub.add_parser("audit", help="Run legacy, branding, manifest, font, and lockfile audits")
    p_audit.set_defaults(func=cmd_audit)

    p_deps = sub.add_parser("deps", help="Inspect host & Android dependency closures and duplicates")
    p_deps.add_argument("--json", action="store_true", help="Emit dependency report as JSON")
    p_deps.set_defaults(func=cmd_deps)

    p_check = sub.add_parser("check", help="Run Android clippy check via cargo-ndk")
    p_check.add_argument("--offline", action="store_true", help="Set CARGO_NET_OFFLINE=true")
    p_check.set_defaults(func=cmd_check)

    p_pgo_train = sub.add_parser("pgo-train", help="Generate merged LLVM PGO .profdata from host portable-core training workloads")
    p_pgo_train.add_argument("--out", type=Path, default=None, help="Output .profdata path (default: target/pgo/ruserbox.profdata)")
    p_pgo_train.add_argument("--offline", action="store_true", help="Set CARGO_NET_OFFLINE=true")
    p_pgo_train.set_defaults(func=cmd_pgo_train)

    p_pgo_merge = sub.add_parser("pgo-merge", help="Merge .profraw files (for example pulled from an Android device) into .profdata")
    p_pgo_merge.add_argument("inputs", nargs="+", type=Path, help=".profraw files or directories containing them")
    p_pgo_merge.add_argument("--out", type=Path, required=True, help="Output .profdata path")
    p_pgo_merge.set_defaults(func=cmd_pgo_merge)

    p_build = sub.add_parser("build", help="Build (Fat LTO + PGO for release), 16 KiB align, sign, verify, and emit dist artifacts")
    p_build.add_argument("--profile", choices=["debug", "release"], default="debug")
    p_build.add_argument("--pgo", choices=["auto", "off", "instrument"], default=None, help="PGO mode (default: auto for release, off for debug)")
    p_build.add_argument("--pgo-profile", type=Path, default=None, help="Path to an existing merged .profdata file (e.g. device-captured)")
    p_build.add_argument("--pgo-retrain", action="store_true", help="Force regenerating the default host PGO profile")
    p_build.add_argument("--pgo-device-dir", default="/data/local/tmp/ruserbox-pgo", help="On-device profile output directory when --pgo instrument is used")
    p_build.add_argument("--out-dir", type=Path, default=None, help="Output directory (default: dist/)")
    p_build.add_argument("--expected-cert-sha256", default=None, help="Expected signing certificate SHA-256")
    p_build.add_argument("--offline", action="store_true", help="Set CARGO_NET_OFFLINE=true")
    p_build.set_defaults(func=cmd_build)

    p_mon = sub.add_parser("build-monitor", help="Build stripped Linux ruserbox-monitor with Fat LTO + PGO")
    p_mon.add_argument("--pgo", choices=["auto", "off"], default="auto", help="PGO mode (default: auto)")
    p_mon.add_argument("--pgo-profile", type=Path, default=None, help="Path to an existing merged .profdata file")
    p_mon.add_argument("--pgo-retrain", action="store_true", help="Force regenerating the default host PGO profile")
    p_mon.add_argument("--out-dir", type=Path, default=None, help="Output directory (default: dist/)")
    p_mon.add_argument("--offline", action="store_true", help="Set CARGO_NET_OFFLINE=true")
    p_mon.set_defaults(func=cmd_build_monitor)

    p_verify = sub.add_parser("verify", help="Verify an existing signed APK against packaging contracts")
    p_verify.add_argument("apk", type=Path)
    p_verify.add_argument("--release", action="store_true", help="Enforce V2+V3 non-debug release signing")
    p_verify.add_argument("--expected-cert-sha256", default=None, help="Expected signing certificate SHA-256")
    p_verify.set_defaults(func=cmd_verify)

    args = parser.parse_args()
    try:
        args.func(args)
    except (OSError, subprocess.CalledProcessError) as err:
        sys.exit(str(err))


if __name__ == "__main__":
    main()
