#!/usr/bin/env bash
# Builds Jake's version of Zed and installs it as "Zed Dev" beside the ordinary Zed.
#
# Zed's own script, script/bundle-mac, also makes a disk image, installs tools for all
# projects, and registers the app for zed:// links. This script does only what a private
# app needs, and never touches /Applications/Zed.app.
#
#   ./build-zed-dev.sh           build, then install unless Zed Dev is running
#   ./build-zed-dev.sh install   install the app that was built last
set -euo pipefail
cd "$(dirname "$0")"

app_name="Zed Dev"
installed="/Applications/${app_name}.app"
target="aarch64-apple-darwin"
tools="$PWD/target/zed-dev-tools"
ready="$PWD/target/zed-dev-ready/${app_name}.app"

# Replacing an app while it runs can make it fail when it next reads one of its files.
install_app() {
    if pgrep -f "${installed}/Contents/MacOS/zed" > /dev/null; then
        echo "The new app is ready. Quit Zed Dev, then run: $PWD/build-zed-dev.sh install"
        return
    fi
    [[ -d "$ready" ]] || { echo "There is no new app to install." >&2; exit 1; }
    rm -rf "$installed"
    mv "$ready" "$installed"
    echo "Installed $installed"
}

if [[ "${1:-}" == "install" ]]; then
    install_app
    exit
fi

# Zed reads this file while it compiles. "dev" gives the app its own name, its own
# identifier, and its own database of windows and recent projects.
echo -n dev > crates/zed/RELEASE_CHANNEL

export ZED_RELEASE_CHANNEL=dev ZED_BUNDLE=true CARGO_BUNDLE_SKIP_BUILD=true
export MACOSX_DEPLOYMENT_TARGET=12.0 CXXFLAGS="-stdlib=libc++"
SDKROOT="$(xcrun --sdk macosx --show-sdk-path)"
export SDKROOT

# The app shows this text in its "licenses" view. A private build has no use for it.
[[ -f assets/licenses.md ]] || echo "See LICENSE-GPL and LICENSE-APACHE in the Zed repository." > assets/licenses.md

if [[ ! -x "$tools/bin/cargo-bundle" ]]; then
    cargo install cargo-bundle --root "$tools" --git https://github.com/zed-industries/cargo-bundle.git --branch zed-deploy
fi
export PATH="$tools/bin:$PATH"

# Apple's shader compiler is a separate download. With runtime_shaders, the app compiles
# its shaders when it starts.
cargo --config .cargo/bundle-config.toml rustc --release --package zed --bin zed --features gpui_platform/runtime_shaders --target "$target" -- -C 'link-arg=-Wl,-unexported_symbol,__R*'
cargo --config .cargo/bundle-config.toml build --release --package cli --target "$target"

# cargo-bundle reads the section [package.metadata.bundle], so the section for "dev"
# gets that name for a moment.
cp crates/zed/Cargo.toml target/zed-cargo-toml.backup
trap 'cp target/zed-cargo-toml.backup crates/zed/Cargo.toml' EXIT
sed -i '' 's/package.metadata.bundle-dev/package.metadata.bundle/' crates/zed/Cargo.toml
app_path="$(cd crates/zed && cargo bundle --release --target "$target" --select-workspace-root | xargs)"
cp target/zed-cargo-toml.backup crates/zed/Cargo.toml
trap - EXIT
[[ "$(basename "$app_path")" == "${app_name}.app" ]] || { echo "Unexpected app: $app_path" >&2; exit 1; }

contents="$app_path/Contents"
cp "target/$target/release/zed" "target/$target/release/cli" "$contents/MacOS/"
cp crates/zed/resources/Document.icns "$contents/Resources/"
# Zed ships its own copy of git. The one in the ordinary Zed is the same version.
cp /Applications/Zed.app/Contents/MacOS/git "$contents/MacOS/"
# Links that start with zed:// should keep opening the ordinary Zed.
/usr/libexec/PlistBuddy -c "Delete :CFBundleURLTypes" "$contents/Info.plist"

identifier="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$contents/Info.plist")"
[[ "$identifier" == "dev.zed.Zed-Dev" ]] || { echo "Unexpected identifier: $identifier" >&2; exit 1; }

sed '/com.apple.developer.associated-domains/,+1d' crates/zed/resources/zed.entitlements > target/zed-dev.entitlements
codesign --force --deep --entitlements target/zed-dev.entitlements --sign - "$app_path"

rm -rf "$(dirname "$ready")"
mkdir -p "$(dirname "$ready")"
mv "$app_path" "$ready"
install_app
