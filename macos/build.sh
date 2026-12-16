#!/bin/sh
# Builds Rustle for macOS (Apple Silicon and/or Apple Intel) and packages Rustle.app,
# a .dmg installer, and a portable .zip into dist/.
#
# Usage:
#   sh macos/build.sh            # native host arch (aarch64 or x86_64)
#   sh macos/build.sh aarch64    # Apple Silicon (arm64)
#   sh macos/build.sh x86_64     # Apple Intel
#   sh macos/build.sh universal  # Universal (arm64 + x86_64)
#   sh macos/build.sh all        # separate Apple Silicon + Apple Intel packages
set -e

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
cd "$root"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
dist="$root/dist"
mkdir -p "$dist"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"

# Keep local folder paths (including spaces, via ASCII unit separator) out of the compiled binary.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
sep=$(printf '\037')
unset RUSTFLAGS
export CARGO_ENCODED_RUSTFLAGS="-C${sep}link-arg=-mmacosx-version-min=11.0${sep}--remap-path-prefix=$root=app${sep}--remap-path-prefix=$cargo_home=cargo"
export CFLAGS_x86_64_apple_darwin="-mmacosx-version-min=11.0"
export CXXFLAGS_x86_64_apple_darwin="-mmacosx-version-min=11.0"
export CFLAGS_aarch64_apple_darwin="-mmacosx-version-min=11.0"
export CXXFLAGS_aarch64_apple_darwin="-mmacosx-version-min=11.0"

ensure_target() {
    if command -v rustup >/dev/null 2>&1; then
        if ! rustup target list --installed | grep -qx "$1"; then
            echo "Installing Rust target $1..."
            rustup target add "$1"
        fi
    fi
}

build_bin() {
    target=$1
    ensure_target "$target"
    echo "Building Rustle $version for $target..."
    cargo build --release --locked --target "$target"
}

package_bin() {
    bin=$1
    arch_tag=$2

    "$here/bundle.sh" "$bin" "$version" "$dist"

    # Create DMG installer with an Applications symlink for drag-and-drop install.
    dmg_stage=$(mktemp -d)
    ditto "$dist/Rustle.app" "$dmg_stage/Rustle.app"
    ln -s /Applications "$dmg_stage/Applications"
    dmg="$dist/rustle-setup-$version-macos-$arch_tag.dmg"
    rm -f "$dmg"
    hdiutil create -volname "Rustle" -srcfolder "$dmg_stage" -ov -format UDZO "$dmg" >/dev/null
    rm -rf "$dmg_stage"
    echo "Made $dmg"

    # Create portable .zip archive as well.
    portable_stage=$(mktemp -d)
    "$here/bundle.sh" "$bin" "$version" "$portable_stage" portable >/dev/null
    zip_out="$dist/rustle-portable-$version-macos-$arch_tag.zip"
    rm -f "$zip_out"
    ditto -c -k --sequesterRsrc --keepParent "$portable_stage/Rustle.app" "$zip_out"
    rm -rf "$portable_stage"
    echo "Made $zip_out"
}

build_and_package() {
    target=$1
    arch_tag=$2
    build_bin "$target"
    package_bin "$root/target/$target/release/rustle" "$arch_tag"
}

host_arch=$(uname -m)
default_mode=$([ "$host_arch" = "arm64" ] && echo "aarch64" || echo "x86_64")
mode="${1:-$default_mode}"

case "$mode" in
    arm64|aarch64|aarch64-apple-darwin)
        build_and_package "aarch64-apple-darwin" "aarch64"
        ;;
    x86_64|intel|x86_64-apple-darwin)
        build_and_package "x86_64-apple-darwin" "x86_64"
        ;;
    universal)
        build_bin "aarch64-apple-darwin"
        build_bin "x86_64-apple-darwin"
        uni_dir=$(mktemp -d)
        lipo -create \
            "$root/target/aarch64-apple-darwin/release/rustle" \
            "$root/target/x86_64-apple-darwin/release/rustle" \
            -output "$uni_dir/rustle"
        package_bin "$uni_dir/rustle" "universal"
        rm -rf "$uni_dir"
        ;;
    all)
        build_and_package "aarch64-apple-darwin" "aarch64"
        build_and_package "x86_64-apple-darwin" "x86_64"
        ;;
    *)
        echo "usage: $0 [aarch64|x86_64|universal|all]"
        exit 1
        ;;
esac
