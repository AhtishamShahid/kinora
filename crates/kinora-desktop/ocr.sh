#!/usr/bin/env bash
# Builds tesseract as one program without libraries of its own, for the system this runs on, and
# puts it with its English data into target/desktop-resources/ocr. It reads only the plain image
# format that documents/ocr.rs writes, so no image libraries are needed.
#
#   ocr.sh <work directory>       needs git, CMake and a C++ compiler
set -euo pipefail
work=$1
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$root/target/desktop-resources/ocr
leptonica=1.87.0
tesseract=5.5.6
# As in Debian's tesseract-ocr-eng, which the container image has.
data=https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0/eng.traineddata
data_sha256=7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2

exe=
[ "${OS:-}" != Windows_NT ] || exe=.exe
prefix=$work/installed

fetch() { [ -d "$work/$1" ] || git -c advice.detachedHead=false clone -q --depth 1 --branch "$2" "https://github.com/$3" "$work/$1"; }
# SW_BUILD: on Windows both would otherwise look for the package manager "sw".
build() {
  local name=$1
  shift
  cmake -S "$work/$name" -B "$work/$name-build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_PREFIX_PATH="$prefix" \
    -DBUILD_SHARED_LIBS=OFF -DSW_BUILD=OFF -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded -DCMAKE_POLICY_DEFAULT_CMP0091=NEW "$@"
  cmake --build "$work/$name-build" --config Release --parallel 4 --target install
}

mkdir -p "$work" "$out/configs" "$out/licenses"
if [ ! -f "$prefix/bin/tesseract$exe" ]; then
  fetch leptonica "$leptonica" DanBloomberg/leptonica
  fetch tesseract "$tesseract" tesseract-ocr/tesseract
  build leptonica -DENABLE_ZLIB=OFF -DENABLE_PNG=OFF -DENABLE_GIF=OFF -DENABLE_JPEG=OFF -DENABLE_TIFF=OFF -DENABLE_WEBP=OFF -DENABLE_OPENJPEG=OFF
  build tesseract -DBUILD_TRAINING_TOOLS=OFF -DDISABLE_ARCHIVE=ON -DDISABLE_CURL=ON -DDISABLE_TIFF=ON -DOPENMP_BUILD=OFF -DGRAPHICS_DISABLED=ON -DENABLE_LTO=OFF -DWIN32_MT_BUILD=ON
  cp "$work/leptonica/leptonica-license.txt" "$prefix/leptonica.txt"
  cp "$work/tesseract/LICENSE" "$prefix/tesseract.txt"
fi
cp "$prefix/bin/tesseract$exe" "$out/"
cp "$prefix/"{leptonica,tesseract}.txt "$out/licenses/"
[ -n "$exe" ] || strip "$out/tesseract"
curl -fsSL --retry 3 -o "$out/eng.traineddata" "$data"
if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
echo "$data_sha256  $out/eng.traineddata" | "${sum[@]}" -c -
echo "tessedit_create_tsv 1" > "$out/configs/tsv"
"$out/tesseract$exe" --version
du -sm "$out"
