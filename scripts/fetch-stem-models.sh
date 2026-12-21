#!/usr/bin/env bash
# Installs the Demucs models that the Stems node's SPLIT uses (see
# crates/audioboard-demix/README.md). This is the only step that goes online:
# once the files are in place, separation runs entirely on this computer.
#
#   scripts/fetch-stem-models.sh            all models (~305 MB), in the user's models folder
#   scripts/fetch-stem-models.sh --fast     only htdemucs_6s (~55 MB): the Fast quality
#   scripts/fetch-stem-models.sh DIR        into DIR (e.g. ./models, which
#                                           scripts/package.sh bundles into the app)
#
# The files are the original Demucs v4 weights (Meta, MIT licence) converted
# to ggml by demucs.cpp's author, pinned to one revision and checked against
# their SHA-256.
set -euo pipefail

repo="https://huggingface.co/datasets/Retrobear/demucs.cpp/resolve/8f58ac0491bbea657275bcd3e38af1ab3a27bfc9"

fast=0
dest=""
for a in "$@"; do
    case "$a" in
        --fast) fast=1 ;;
        -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
        *) dest="$a" ;;
    esac
done

if [ -z "$dest" ]; then
    case "$(uname -s)" in
        Darwin) dest="$HOME/Library/Application Support/AudioBoard/models" ;;
        MINGW*|MSYS*|CYGWIN*) dest="$APPDATA/AudioBoard/models" ;;
        *) dest="${XDG_DATA_HOME:-$HOME/.local/share}/audioboard/models" ;;
    esac
fi
mkdir -p "$dest"

# name sha256
models=(
    "ggml-model-htdemucs-6s-f16.bin 09704f4ceae204e56e77d5eefd6ac71d7275be81fd507e6913371d59abcee856"
)
if [ "$fast" = 0 ]; then
    models+=(
        "ggml-model-htdemucs_ft_vocals-4s-f16.bin 19186500a45a551a034d96e9500415ebe73c8bd570bf55337ddc8cc8f53a9120"
        "ggml-model-htdemucs_ft_drums-4s-f16.bin cda268755cc80deb5f4616a99f9d09f26bc5ce3882aa35e0bc504708a12604bb"
        "ggml-model-htdemucs_ft_bass-4s-f16.bin e6ded215aa15fb4eff7a37f3a51fd596ee17c94ae0ddb7ef3f2f6ecf8b86cdb5"
    )
fi

sha() {
    if command -v shasum >/dev/null; then shasum -a 256 "$1" | cut -d' ' -f1
    else sha256sum "$1" | cut -d' ' -f1; fi
}

for m in "${models[@]}"; do
    set -- $m
    name=$1 want=$2
    file="$dest/$name"
    if [ -f "$file" ] && [ "$(sha "$file")" = "$want" ]; then
        echo "ok        $name"
        continue
    fi
    echo "fetching  $name"
    curl -fL --retry 3 --progress-bar -o "$file.part" "$repo/$name"
    got=$(sha "$file.part")
    if [ "$got" != "$want" ]; then
        rm -f "$file.part"
        echo "checksum mismatch for $name (got $got)" >&2
        exit 1
    fi
    mv "$file.part" "$file"
done
echo "Models in: $dest"
