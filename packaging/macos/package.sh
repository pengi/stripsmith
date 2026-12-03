#!/usr/bin/env bash
# Builds macOS packages of stripsmith into dist/.
#
# Usage: packaging/macos/package.sh "<formats>" <version> <target>
#   formats  space-separated list of dmg, tar
#   version  semantic version, equal to [workspace.package] version
#   target   universal-apple-darwin, aarch64-apple-darwin or x86_64-apple-darwin
#
# Expects, relative to the repository root:
#   target/<triple>/release/{stripsmith,stripsmith-gui,stripsmith-mcp}
#       for each triple of the target (universal-apple-darwin: both
#       aarch64-apple-darwin and x86_64-apple-darwin), from
#       `cargo build --release --locked --target <triple>...`
#   THIRD-PARTY-LICENSES.html
#       from `cargo about generate --locked --fail --target <triple>... -o THIRD-PARTY-LICENSES.html about.hbs`
#   assets/icon/stripsmith-<N>.png
#
# MACOSX_DEPLOYMENT_TARGET, the deployment target of the build, becomes
# LSMinimumSystemVersion of the app (default 11.0).
#
# Needs the Xcode command line tools: lipo, iconutil, codesign, hdiutil.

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

# macOS ships bash 3.2: no associative arrays, no ${var,,}, and "${a[@]}"
# of an empty array fails under `set -u`.
bins=(stripsmith stripsmith-gui stripsmith-mcp)
min_macos=${MACOSX_DEPLOYMENT_TARGET:-11.0}
work="target/stripsmith-macos"
bindir="$work/bin"

for f in $formats; do
    case $f in
        dmg | tar) ;;
        *) fail "[package error]: Unknown format \`$f\`" ;;
    esac
done

# The binaries carry the version from Cargo.toml, the package names the
# version from the argument; a mismatch would publish files with different
# versions.
pkgid=$(cargo pkgid --offline -p stripsmith-gui)
cargo_version=${pkgid##*[#@]}
[[ $cargo_version == "$version" ]] \
    || fail "[package error]: Version mismatch, argument \`$version\`, Cargo.toml \`$cargo_version\`"

# Architecture name of the packages, Rust targets of the slices and their
# Mach-O architecture names (for `lipo -verify_arch`).
case $target in
    universal-apple-darwin)
        arch=universal
        triples=(aarch64-apple-darwin x86_64-apple-darwin)
        archs=(arm64 x86_64)
        ;;
    aarch64-apple-darwin)
        arch=aarch64
        triples=(aarch64-apple-darwin)
        archs=(arm64)
        ;;
    x86_64-apple-darwin)
        arch=x86_64
        triples=(x86_64-apple-darwin)
        archs=(x86_64)
        ;;
    *) fail "[package error]: Unsupported target \`$target\`" ;;
esac

for t in "${triples[@]}"; do
    for b in "${bins[@]}"; do
        [[ -x target/$t/release/$b ]] || fail "[package error]: Missing binary \`target/$t/release/$b\`"
    done
done
for f in THIRD-PARTY-LICENSES.html LICENSE README.md; do
    [[ -f $f ]] || fail "[package error]: Missing \`$f\`"
done
# Each iconset entry with its source PNG; @2x entries take the PNG of
# twice the size.
iconset=(
    "icon_16x16.png 16" "icon_16x16@2x.png 32"
    "icon_32x32.png 32" "icon_32x32@2x.png 64"
    "icon_128x128.png 128" "icon_128x128@2x.png 256"
    "icon_256x256.png 256" "icon_256x256@2x.png 512"
    "icon_512x512.png 512" "icon_512x512@2x.png 1024"
)
for entry in "${iconset[@]}"; do
    n=${entry#* }
    [[ -f assets/icon/stripsmith-$n.png ]] || fail "[package error]: Missing icon \`assets/icon/stripsmith-$n.png\`"
done

# Bundle and type identifiers in reverse DNS of the GitHub Pages domain of
# the repository: https://github.com/<owner>/<repo> gives
# io.github.<owner>.<repo>. Identifiers allow letters, digits, `-` and `.`.
repo_url=$(sed -n 's/^repository = "\(.*\)"$/\1/p' Cargo.toml)
[[ $repo_url =~ ^https://github\.com/([A-Za-z0-9-]+)/([A-Za-z0-9.-]+)$ ]] \
    || fail "[package error]: Invalid repository URL in Cargo.toml, expected https://github.com/<owner>/<repo>: \`$repo_url\`"
bundle_id=$(printf 'io.github.%s.%s' "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]%.git}" | tr '[:upper:]' '[:lower:]')
type_id="$bundle_id.template"

# CFBundleVersion takes up to three period-separated integers, so
# pre-release and build metadata are dropped: 0.1.0-rc.1 becomes 0.1.0.
# CFBundleShortVersionString, shown in Finder, keeps the full version.
bundle_version=${version%%[-+]*}
[[ $bundle_version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
    || fail "[package error]: Invalid version \`$version\`, expected <major>.<minor>.<patch>"

rm -rf "$work"
mkdir -p "$bindir" dist

# Universal binaries; a single-architecture target is copied as built.
for b in "${bins[@]}"; do
    inputs=()
    for t in "${triples[@]}"; do
        inputs+=("target/$t/release/$b")
    done
    if [[ ${#inputs[@]} -gt 1 ]]; then
        lipo -create -output "$bindir/$b" "${inputs[@]}"
    else
        cp "${inputs[0]}" "$bindir/$b"
    fi
    lipo "$bindir/$b" -verify_arch "${archs[@]}" \
        || fail "[package error]: Missing architecture in \`$bindir/$b\`, expected ${archs[*]}"
done

# Documentation shipped in both packages; licenses/ holds the licences of
# bundled assets such as fonts.
docdir="$work/doc"
mkdir -p "$docdir/licenses"
cp LICENSE THIRD-PARTY-LICENSES.html README.md "$docdir/"
cp licenses/* "$docdir/licenses/"

for f in $formats; do
    case $f in
        dmg)
            app="$work/dmg/stripsmith.app"
            mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
            install -m 755 "$bindir/stripsmith-gui" "$app/Contents/MacOS/"
            cp -R "$docdir/." "$app/Contents/Resources/"

            icondir="$work/stripsmith.iconset"
            mkdir -p "$icondir"
            for entry in "${iconset[@]}"; do
                cp "assets/icon/stripsmith-${entry#* }.png" "$icondir/${entry%% *}"
            done
            iconutil -c icns -o "$app/Contents/Resources/stripsmith.icns" "$icondir"

            # NSBonjourServices lists the mDNS service types that printer
            # discovery browses (SERVICE_TYPES in
            # crates/stripsmith-app/src/discover.rs). macOS asks for Local
            # Network permission with NSLocalNetworkUsageDescription before
            # the first connection to a printer or mDNS query.
            cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>stripsmith</string>
	<key>CFBundleExecutable</key>
	<string>stripsmith-gui</string>
	<key>CFBundleIconFile</key>
	<string>stripsmith.icns</string>
	<key>CFBundleIdentifier</key>
	<string>$bundle_id</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>stripsmith</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$bundle_version</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.productivity</string>
	<key>LSMinimumSystemVersion</key>
	<string>$min_macos</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSHumanReadableCopyright</key>
	<string>GPL-2.0-or-later</string>
	<key>NSLocalNetworkUsageDescription</key>
	<string>stripsmith finds label printers on the local network and sends labels to them.</string>
	<key>NSBonjourServices</key>
	<array>
		<string>_ipp._tcp</string>
		<string>_pdl-datastream._tcp</string>
	</array>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeName</key>
			<string>stripsmith label template</string>
			<key>CFBundleTypeRole</key>
			<string>Editor</string>
			<key>CFBundleTypeIconFile</key>
			<string>stripsmith.icns</string>
			<key>LSHandlerRank</key>
			<string>Owner</string>
			<key>LSItemContentTypes</key>
			<array>
				<string>$type_id</string>
			</array>
		</dict>
	</array>
	<key>UTExportedTypeDeclarations</key>
	<array>
		<dict>
			<key>UTTypeIdentifier</key>
			<string>$type_id</string>
			<key>UTTypeDescription</key>
			<string>stripsmith label template</string>
			<key>UTTypeIconFile</key>
			<string>stripsmith.icns</string>
			<key>UTTypeConformsTo</key>
			<array>
				<string>public.zip-archive</string>
				<string>public.data</string>
			</array>
			<key>UTTypeTagSpecification</key>
			<dict>
				<key>public.filename-extension</key>
				<array>
					<string>strip</string>
				</array>
				<key>public.mime-type</key>
				<array>
					<string>application/vnd.stripsmith.template+zip</string>
				</array>
			</dict>
		</dict>
	</array>
</dict>
</plist>
EOF
            printf 'APPL????' > "$app/Contents/PkgInfo"
            chmod -R u=rwX,go=rX "$app"

            # Ad-hoc signature: Apple silicon runs no unsigned code, and
            # adding Info.plist and resources invalidates the signature the
            # linker made. Without a Developer ID the app is not notarized.
            codesign --force --deep --sign - "$app"
            codesign --verify --strict "$app" \
                || fail "[package error]: Invalid signature of \`$app\`"

            # The volume shows the app beside a link to /Applications to
            # drag it onto.
            ln -s /Applications "$work/dmg/Applications"
            cp LICENSE "$work/dmg/"
            dmg="dist/stripsmith-$version-macos-$arch.dmg"
            rm -f "$dmg"
            # hdiutil on CI runners fails now and then with `Resource busy`
            # while a previous image is still detaching.
            ok=
            for attempt in 1 2 3; do
                if hdiutil create -volname stripsmith -srcfolder "$work/dmg" \
                    -fs HFS+ -format UDZO -ov "$dmg"; then
                    ok=1
                    break
                fi
                echo "hdiutil create failed (attempt $attempt), retrying" >&2
                sleep 5
            done
            [[ -n $ok ]] || fail "[package error]: Cannot create disk image \`$dmg\`"
            ;;
        tar)
            name="stripsmith-$version-macos-$arch"
            stage="$work/tar/$name"
            mkdir -p "$stage"
            for b in stripsmith stripsmith-mcp; do
                install -m 755 "$bindir/$b" "$stage/"
                # Same reason as for the app: the linker signature does not
                # survive stripping and merging on every toolchain version.
                codesign --force --sign - "$stage/$b"
            done
            cp -R "$docdir/." "$stage/"
            chmod -R u=rwX,go=rX "$stage"
            # COPYFILE_DISABLE keeps extended attributes out of the archive,
            # which other systems extract as `._<name>` files.
            COPYFILE_DISABLE=1 tar -C "$work/tar" --uid 0 --gid 0 --uname root --gname wheel \
                -czf "dist/$name.tar.gz" "$name"
            ;;
    esac
done

ls -l dist/
