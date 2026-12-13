#!/usr/bin/env bash
# Type-check the Windows-only code without Windows.
#
# The tray, the engine, the WASAPI modules and the Calibrate window only
# compile on Windows, so a mistake in them used to show up minutes later on
# the build machine. This script checks them here, in seconds, against the
# real Windows bindings:
#
#   1. Copy the sources to target/wincheck and turn every `cfg(windows)`
#      on (and `cfg(not(windows))` off).
#   2. Copy the four `windows*` binding crates out of cargo's download
#      cache and do the same to them: on other systems they compile to
#      nothing, which is why a plain `cargo check` here says nothing.
#   3. `cargo check` the copy against those. Nothing is linked or run.
#
# It finds wrong names, wrong types, wrong argument counts and borrow
# errors. It cannot tell whether a window looks right or audio flows: the
# Windows workflow and a person at the machine do that.
#
# Exit 0: no errors and no warnings in this project's code.
# Exit 3: cannot run here (the binding crates are not in cargo's cache).
# Usage: scripts/wincheck.sh
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
work=$root/target/wincheck
bindings=$work/bindings

registry=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ 2>/dev/null | head -1 || true)
version_of() { awk -v n="$1" '$1=="name" && $3=="\""n"\"" {getline; gsub(/"/,"",$3); print $3; exit}' Cargo.lock; }
crates="windows windows-core windows-result windows-strings"
for c in $crates; do
    v=$(version_of "$c")
    if [ -z "$registry" ] || [ ! -d "$registry$c-$v" ]; then
        echo "wincheck: $c $v is not in cargo's cache here; skipped"
        exit 3
    fi
done

# The bindings change only with Cargo.lock: copy them once per version.
stamp=$(for c in $crates; do echo "$c-$(version_of "$c")"; done | tr '\n' ' ')
if [ "$(cat "$bindings/.stamp" 2>/dev/null || true)" != "$stamp" ]; then
    rm -rf "$bindings"; mkdir -p "$bindings"
    for c in $crates; do
        cp -r "$registry$c-$(version_of "$c")" "$bindings/$c"
        rm -f "$bindings/$c/Cargo.toml.orig" "$bindings/$c/.cargo-checksum.json"
    done
    grep -rlE 'cfg\((not\()?windows\)|all\(windows,|cfg_attr\(windows,' "$bindings" --include='*.rs' | xargs -r sed -i \
        -e 's/cfg(not(windows))/cfg(any())/g' -e 's/cfg(windows)/cfg(all())/g' \
        -e 's/all(windows,/all(all(),/g' -e 's/cfg_attr(windows,/cfg_attr(all(),/g' -e 's/not(windows)/any()/g'
    # Conversions between OsStr and UTF-16 exist only in Windows' std.
    sed -i \
        -e 's/std::os::windows::ffi::OsStringExt::from_wide(self.as_wide())/{ let _ = self.as_wide(); std::ffi::OsString::new() }/' \
        -e 's/std::os::windows::ffi::OsStrExt::encode_wide(\([a-z]*\))/\1.to_string_lossy().encode_utf16().collect::<Vec<u16>>().into_iter()/' \
        "$bindings/windows-strings/src/hstring.rs"
    echo "$stamp" > "$bindings/.stamp"
fi

rm -rf "$work/src" "$work/vendor" "$work/resources"
cp -r src vendor resources Cargo.toml Cargo.lock build.rs "$work/"
cd "$work"
grep -rlE 'cfg\((not\()?windows\)|cfg_attr\(windows,' src | xargs -r sed -i \
    -e 's/cfg(not(windows))/cfg(any())/g' -e 's/cfg(windows)/cfg(all())/g' -e 's/cfg_attr(windows, /cfg_attr(all(), /g'
# The Windows-only dependencies become ordinary ones, taken from the copies.
sed -i -e "/^\[target.'cfg(windows)'.dependencies\]/d" \
    -e "s/^\[target.'cfg(windows)'.dependencies\.\(.*\)\]/[dependencies.\1]/" Cargo.toml
for c in $crates; do
    echo "$c = { path = \"bindings/$c\" }" >> Cargo.toml
done

export CARGO_TARGET_DIR=$work/target
if ! out=$(cargo check --offline --lib --bins --message-format short 2>&1); then
    echo "$out" | grep -v '^bindings/' | grep -E '^(src/|error)' || echo "$out" | tail -20
    echo "wincheck: FAILED"
    exit 1
fi
# Warnings in this project's own files count; the bindings' own do not.
if echo "$out" | grep -E '^src/.*warning'; then
    echo "wincheck: FAILED (warnings)"
    exit 1
fi
echo "wincheck: PASS (Windows-only code type-checks against the windows $(version_of windows) bindings)"
