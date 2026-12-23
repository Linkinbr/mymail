#!/usr/bin/env bash
# Build the Windows x64 setup program from Linux:
#   target/flectar-mail-windows-x64-setup.exe
#
# Runs scripts/build-windows-exe.sh first, whose header lists its setup steps;
# FLECTAR_SKIP_BUILD=1 packs the executable of the last build instead.
#
# One-time setup:
#   sudo dpkg --add-architecture i386 && sudo apt update
#   sudo apt install wine wine32:i386 wine64 xvfb
# Inno Setup is downloaded on first use and runs in a Wine folder of its own
# under target/windows.
set -euo pipefail

project_dir="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"
build_dir="$project_dir/target/windows"
staging_dir="$project_dir/target/package/windows"
setup="$project_dir/target/flectar-mail-windows-x64-setup.exe"
# The version native-platforms.yml compiles the installer with.
inno_url=https://github.com/jrsoftware/issrc/releases/download/is-6_5_4/innosetup-6.5.4.exe
inno_sha256=fa73bf47a4da250d185d07561c2bfda387e5e20db77e4570004cf6a133cc10b1
prefix="$build_dir/wine"
compiler="$prefix/drive_c/inno/ISCC.exe"

for tool in curl wine wineserver xvfb-run; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    printf '%s is missing. See the setup steps at the top of %s.\n' "$tool" "$0" >&2
    exit 1
  fi
done

# Wine gets only the variables it needs, whatever the shell exports.
in_wine() {
  mkdir -p "$build_dir/wine-home"
  env -i PATH="$PATH" HOME="$build_dir/wine-home" WINEPREFIX="$prefix" \
    WINEDEBUG=-all WINEDLLOVERRIDES='mscoree,mshtml=' \
    xvfb-run -a bash -c 'wine "$@"; status=$?; wineserver -w; exit $status' wine "$@"
}

bash "$project_dir/scripts/build-windows-exe.sh" "$@"

if [[ ! -f "$compiler" ]]; then
  inno="$build_dir/innosetup.exe"
  curl -fsSL -o "$inno" "$inno_url"
  printf '%s  %s\n' "$inno_sha256" "$inno" | sha256sum --check --quiet
  in_wine "$inno" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /ALLUSERS '/DIR=C:\inno'
fi

version="$(python3 -c 'import sys, tomllib
print(tomllib.load(open(sys.argv[1], "rb"))["package"]["version"])' "$project_dir/Cargo.toml")"
# installer.iss packs everything in this folder.
rm -rf "$staging_dir"
mkdir -p "$staging_dir"
cp -R "$build_dir/flectar-mail/." "$staging_dir/"
rm -f "$setup"
in_wine "$compiler" /Qp "/DAppVersion=$version" "/DNativeVersion=${version%%-*}" /DArch=x64 \
  "Z:${project_dir//\//\\}\\platform\\windows\\installer.iss"
printf 'Windows installer ready:\n  %s\n' "$setup"
