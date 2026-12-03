#!/usr/bin/env bash
# Builds Linux packages of stripsmith into dist/.
#
# Usage: packaging/linux/package.sh "<formats>" <version> <target>
#   formats  space-separated list of deb, rpm, tar
#   version  semantic version, equal to [workspace.package] version
#   target   Rust target triple of the release build
#
# Expects, relative to the repository root:
#   target/<target>/release/{stripsmith,stripsmith-gui,stripsmith-mcp}
#       from `cargo build --release --locked --target <target>`
#   THIRD-PARTY-LICENSES.html
#       from `cargo about generate --locked --fail --target <target> -o THIRD-PARTY-LICENSES.html about.hbs`
#   assets/icon/stripsmith.svg, assets/icon/stripsmith-<N>.png
#
# deb needs cargo-deb, rpm needs cargo-generate-rpm.

set -euo pipefail

fail() {
    echo "$1" >&2
    exit 1
}

[[ $# -eq 3 ]] || fail "[usage error]: Expected 3 arguments: \"<formats>\" <version> <target>"
formats=$1
version=$2
target=$3

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

bins=(stripsmith stripsmith-gui stripsmith-mcp)
icon_sizes=(16 32 48 64 128 256 512)
bindir="target/$target/release"
docdir="target/stripsmith-doc"

for f in $formats; do
    case $f in
        deb | rpm | tar) ;;
        *) fail "[package error]: Unknown format \`$f\`" ;;
    esac
done

# The deb and rpm tools read the version from Cargo.toml, the tarball name
# from the argument; a mismatch would publish files with different versions.
pkgid=$(cargo pkgid --offline -p stripsmith-gui)
cargo_version=${pkgid##*[#@]}
[[ $cargo_version == "$version" ]] \
    || fail "[package error]: Version mismatch, argument \`$version\`, Cargo.toml \`$cargo_version\`"

# Architecture name of the tarball and the RPM (uname -m style); cargo-deb
# maps the target to the Debian name (amd64, arm64, riscv64) on its own.
case $target in
    x86_64-unknown-linux-gnu) arch=x86_64 ;;
    aarch64-unknown-linux-gnu) arch=aarch64 ;;
    riscv64gc-unknown-linux-gnu) arch=riscv64 ;;
    *) fail "[package error]: Unsupported target \`$target\`" ;;
esac

for b in "${bins[@]}"; do
    [[ -x $bindir/$b ]] || fail "[package error]: Missing binary \`$bindir/$b\`"
done
[[ -f THIRD-PARTY-LICENSES.html ]] || fail "[package error]: Missing \`THIRD-PARTY-LICENSES.html\`"
icons=(assets/icon/stripsmith.svg)
for n in "${icon_sizes[@]}"; do
    icons+=("assets/icon/stripsmith-$n.png")
done
for icon in "${icons[@]}"; do
    [[ -f $icon ]] || fail "[package error]: Missing icon \`$icon\`"
done

# Documentation for /usr/share/doc/stripsmith; README.md is optional.
rm -rf "$docdir"
mkdir -p "$docdir/licenses"
cp LICENSE THIRD-PARTY-LICENSES.html "$docdir/"
cp licenses/* "$docdir/licenses/"
if [[ -f README.md ]]; then
    cp README.md "$docdir/"
fi

mkdir -p dist

for f in $formats; do
    case $f in
        deb)
            # `~` sorts a pre-release before its release, as in semver; a
            # `-` would start a Debian revision instead.
            cargo deb --no-build --locked --target "$target" -p stripsmith-gui \
                --deb-version "${version//-/\~}" --output dist/
            ;;
        rpm)
            # RPM versions cannot contain `-`.
            cargo generate-rpm --target "$target" -p crates/stripsmith-gui \
                --set-metadata "version = \"${version//-/\~}\"" \
                --arch "$arch" --output dist/
            ;;
        tar)
            name="stripsmith-$version-linux-$arch"
            stage="target/stripsmith-tar/$name"
            rm -rf "target/stripsmith-tar"
            # Relocatable prefix layout: extract with --strip-components=1
            # into /usr/local or ~/.local.
            install -d "$stage/bin" "$stage/share/applications" "$stage/share/mime/packages" \
                "$stage/share/icons/hicolor/scalable/apps" "$stage/share/doc"
            for b in "${bins[@]}"; do
                install -m 755 "$bindir/$b" "$stage/bin/"
            done
            install -m 644 packaging/linux/stripsmith.desktop "$stage/share/applications/"
            install -m 644 packaging/linux/stripsmith.xml "$stage/share/mime/packages/"
            install -m 644 assets/icon/stripsmith.svg "$stage/share/icons/hicolor/scalable/apps/"
            for n in "${icon_sizes[@]}"; do
                install -d "$stage/share/icons/hicolor/${n}x$n/apps"
                install -m 644 "assets/icon/stripsmith-$n.png" "$stage/share/icons/hicolor/${n}x$n/apps/stripsmith.png"
            done
            cp -R "$docdir" "$stage/share/doc/stripsmith"
            chmod -R u=rwX,go=rX "$stage/share/doc/stripsmith"
            tar -C "target/stripsmith-tar" --owner=0 --group=0 --numeric-owner --sort=name \
                -czf "dist/$name.tar.gz" "$name"
            ;;
    esac
done

# GitHub renames release assets with special characters such as `~`, which
# would leave SHA256SUMS naming files that do not exist.
for f in dist/*~*; do
    if [[ -e $f ]]; then
        mv "$f" "${f//\~/-}"
    fi
done

ls -l dist/
