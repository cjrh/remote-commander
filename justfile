appimage:
    #!/usr/bin/env bash
    set -euo pipefail
    arch=$(uname -m)
    out="$PWD/target/appimage"
    mkdir -p "$out"
    stage=$(mktemp -d "$out/stage.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    cargo build --locked --release --bins
    runtime="$out/runtime-$arch"
    if [[ ! -s "$runtime" ]]; then
        curl -fsSL --retry 3 "https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-$arch" -o "$stage/runtime"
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
