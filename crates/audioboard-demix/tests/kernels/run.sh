#!/usr/bin/env bash
# Checks the rewritten kernels (vendor/demucs.cpp/src: the convolutions, the
# norms, the GLU, the attention) against demucs.cpp's own (upstream/, as
# vendored before the rewrite) on random data, for every shape the models use.
# Needs a C++17 compiler; x86-64 builds for AVX2 like the crate.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
crate="$here/../.."
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

# upstream's sources in a namespace (and include guards) of their own
for f in "$here"/upstream/*; do
  sed -e 's/demucscpp/demucs_ref/g' -e 's/\([A-Z_]*\)_HPP/\1_REF_HPP/g' \
      -e 's/#include "\([a-z_]*\)\.hpp"/#include "ref_\1.hpp"/' \
      -e 's/#include "ref_audioboard_hooks.hpp"/#include "audioboard_hooks.hpp"/' \
      "$f" > "$out/ref_$(basename "$f")"
done

cxx="${CXX:-c++}"
flags=(-std=c++17 -O2 -DNDEBUG -I"$out" -I"$crate/vendor/demucs.cpp/src" -I"$crate/cpp" -I"$crate/vendor/eigen")
[ "$(uname -m)" = x86_64 ] && flags+=(-mavx2 -mfma -mf16c)

"$cxx" "${flags[@]}" "$here/conv_test.cpp" -o "$out/conv_test"
"$cxx" "${flags[@]}" "$here/layers_test.cpp" "$out/ref_layers.cpp" "$out/ref_lstm.cpp" \
  "$crate/vendor/demucs.cpp/src/layers.cpp" "$crate/vendor/demucs.cpp/src/lstm.cpp" -o "$out/layers_test"
"$out/conv_test"
"$out/layers_test"
