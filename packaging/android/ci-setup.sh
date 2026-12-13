#!/bin/sh
# Prepares a GitHub Ubuntu runner to build the Android app: the SDK parts
# (the runner has the SDK and its manager, not these versions), cargo-apk2,
# and the C compilers for the crates with C/C++ code (SQLite, ring,
# fxtranslate), so that plain `cargo clippy --target ...` works too.
# Versions are pinned: the same as used to make the APK locally.
set -eu
ndk=30.0.16248370

"$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" --install \
  "ndk;$ndk" "platforms;android-36" "build-tools;36.1.0" > /dev/null
command -v cargo-apk2 > /dev/null || cargo install --locked cargo-apk2 --version 1.6.0

ndk_root="$ANDROID_HOME/ndk/$ndk"
bin="$ndk_root/toolchains/llvm/prebuilt/linux-x86_64/bin"
# 26 = min_sdk_version in crates/cevirgec-android/Cargo.toml.
{
  echo "ANDROID_NDK_ROOT=$ndk_root"
  echo "CC_aarch64_linux_android=$bin/aarch64-linux-android26-clang"
  echo "CXX_aarch64_linux_android=$bin/aarch64-linux-android26-clang++"
  echo "AR_aarch64_linux_android=$bin/llvm-ar"
  echo "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$bin/aarch64-linux-android26-clang"
} >> "$GITHUB_ENV"
