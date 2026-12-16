#!/bin/sh
# Builds the release binary for Apple Intel (x86_64-apple-darwin) and packages
# Rustle.app, a .dmg installer, and a portable .zip into dist/.
set -e

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
cd "$root"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
target="x86_64-apple-darwin"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"

# Ensure the Apple Intel Rust target is installed when using rustup.
if command -v rustup >/dev/null 2>&1; then
    if ! rustup target list --installed | grep -qx "$target"; then
        echo "Installing Rust target $target..."
        rustup target add "$target"
    fi
fi

# Keep local folder paths (including spaces, via ASCII unit separator) out of the compiled binary.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
sep=$(printf '\037')
unset RUSTFLAGS
export CARGO_ENCODED_RUSTFLAGS="-C${sep}link-arg=-mmacosx-version-min=11.0${sep}--remap-path-prefix=$root=app${sep}--remap-path-prefix=$cargo_home=cargo"
export CFLAGS_x86_64_apple_darwin="-mmacosx-version-min=11.0"
export CXXFLAGS_x86_64_apple_darwin="-mmacosx-version-min=11.0"

echo "Building Rustle $version for $target..."
cargo build --release --locked --target "$target"

bin="$root/target/$target/release/rustle"
dist="$root/dist"
mkdir -p "$dist"

"$here/bundle.sh" "$bin" "$version" "$dist"

# Create DMG installer with an Applications symlink for drag-and-drop install.
dmg_stage=$(mktemp -d)
trap 'rm -rf "$dmg_stage"' EXIT
ditto "$dist/Rustle.app" "$dmg_stage/Rustle.app"
ln -s /Applications "$dmg_stage/Applications"
dmg="$dist/rustle-setup-$version-macos-x86_64.dmg"
rm -f "$dmg"
hdiutil create -volname "Rustle" -srcfolder "$dmg_stage" -ov -format UDZO "$dmg" >/dev/null
echo "Made $dmg"

# Create portable .zip archive as well.
portable_stage=$(mktemp -d)
trap 'rm -rf "$dmg_stage" "$portable_stage"' EXIT
"$here/bundle.sh" "$bin" "$version" "$portable_stage" portable >/dev/null
zip_out="$dist/rustle-portable-$version-macos-x86_64.zip"
rm -f "$zip_out"
ditto -c -k --sequesterRsrc --keepParent "$portable_stage/Rustle.app" "$zip_out"
echo "Made $zip_out"
