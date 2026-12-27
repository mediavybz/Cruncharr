#!/bin/sh
# Builds the web page into assets/app, from where the server takes it. Another folder can be given.
# Needs the target wasm32-unknown-unknown and the version of wasm-bindgen-cli named in ui/Cargo.toml.
set -eu
cd "$(dirname "$0")/.."
folder="${1:-assets/app}"

# The compiler writes file names into the program. They must not name folders of this computer.
native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
home="$(native "$HOME")"
cargo_home="$(native "${CARGO_HOME:-$HOME/.cargo}")"
here="$(native "$PWD")"
between="$(printf '\037')"
flags="--remap-path-prefix=$home=/home$between--remap-path-prefix=$cargo_home=/cargo"
flags="$flags$between--remap-path-prefix=$here=/cruncharr"
CARGO_ENCODED_RUSTFLAGS="$flags" \
    cargo build --locked --profile web --target wasm32-unknown-unknown -p cruncharr-ui

PATH="$PWD/target/tools/bin:$PATH"
program="${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/web/cruncharr-ui.wasm"
wasm-bindgen "$program" --target web --no-typescript --out-dir "$folder" --out-name cruncharr

for path in "$home" "$cargo_home" "$here"; do
    if LC_ALL=C grep -aFq -e "$path" "$folder/cruncharr_bg.wasm"; then
        echo "The page contains the path $path" >&2
        exit 1
    fi
done
