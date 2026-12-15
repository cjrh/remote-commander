appimage:
    #!/usr/bin/env bash
    set -euo pipefail
    arch=$(uname -m)
    out="$PWD/target/appimage"
    mkdir -p "$out"
    stage=$(mktemp -d "$out/stage.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    cargo build --locked --release --bins
    case "$arch" in
        x86_64) runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
        aarch64) runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
        *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
    esac
    runtime="$out/runtime-$arch"
    if [[ ! -s "$runtime" ]] || ! printf '%s  %s\n' "$runtime_sha" "$runtime" | sha256sum --check --status; then
        curl -fsSL --retry 3 "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" -o "$stage/runtime"
        printf '%s  %s\n' "$runtime_sha" "$stage/runtime" | sha256sum --check
        mv "$stage/runtime" "$runtime"
    fi
    dir="$stage/RemoteCommander.AppDir"
    for bin in remote-commander remote-command-server remote-command; do
        install -Dm755 "target/release/$bin" "$dir/usr/bin/$bin"
    done
    install -Dm644 LICENSE "$dir/usr/share/doc/remote-commander/LICENSE"
    install -Dm644 packaging/remote-commander.desktop "$dir/usr/share/applications/remote-commander.desktop"
    install -Dm644 packaging/remote-commander.svg "$dir/usr/share/icons/hicolor/scalable/apps/remote-commander.svg"
    ln -s usr/bin/remote-commander "$dir/AppRun"
    ln -s usr/share/applications/remote-commander.desktop "$dir/remote-commander.desktop"
    ln -s usr/share/icons/hicolor/scalable/apps/remote-commander.svg "$dir/remote-commander.svg"
    image="remote-commander-$arch.AppImage"
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$arch" appimagetool --no-appstream --runtime-file "$runtime" "$dir" "$stage/$image"
    mv "$stage/$image" "$out/$image"
    echo "Built $out/$image"
