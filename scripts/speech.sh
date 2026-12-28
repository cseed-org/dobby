#!/bin/sh
# Gets what a build of dobby-transcribe with the feature `speech` needs, and the model for its tests:
#   scripts/speech.sh <folder>
# Afterwards <folder>/libs is for SHERPA_ONNX_ARCHIVE_DIR and <folder>/model for DOBBY_SPEECH_MODEL.
# With --archive before the folder, it gets only the model's archive, as it is, into that folder.
# About 520 MB. Everything is pinned by its SHA-256. The Dockerfile pins the same libraries.
set -eu

only=
if [ "$1" = --archive ]; then only=archive; shift; fi
folder=$1
releases=https://github.com/k2-fsa/sherpa-onnx/releases/download
version=2.0.4
case $(uname -m) in
    x86_64) arch=x64 sum=26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed ;;
    aarch64) arch=aarch64 sum=c0bf26fb6bee71201992fed8b331d5788041f95c5a38697f10d4926787502916 ;;
    *) echo "There are no speech libraries for $(uname -m)." >&2 && exit 1 ;;
esac
library=sherpa-onnx-v$version-linux-$arch-static-lib.tar.bz2
model=sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8

# get <address> <SHA-256> <file>
get() {
    curl -fsSL --retry 4 --retry-all-errors -o "$3.new" "$1"
    echo "$2  $3.new" | sha256sum --check --strict --quiet
    mv "$3.new" "$3"
}

get_archive() {
    get "$releases/asr-models/$model.tar.bz2" \
        32138e576b4f074155bb3c51f3a7c242c741948b5fce2c6e670cfbf43ccd4775 "$folder/$model.tar.bz2"
}

if [ -n "$only" ]; then
    mkdir -p "$folder"
    get_archive
    exit
fi

mkdir -p "$folder/libs" "$folder/model"
[ -f "$folder/libs/$library" ] || get "$releases/v$version/$library" "$sum" "$folder/libs/$library"
[ -f "$folder/model/silero_vad.onnx" ] || get "$releases/asr-models/silero_vad.onnx" \
    9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6 "$folder/model/silero_vad.onnx"
if [ ! -f "$folder/model/tokens.txt" ]; then
    get_archive
    tar -xjf "$folder/$model.tar.bz2" -C "$folder"
    mv "$folder/$model/test_wavs/0.wav" "$folder/model/sentence.wav"
    mv "$folder/$model"/*.int8.* "$folder/$model/tokens.txt" "$folder/model/"
    # One of them is for its owner only.
    chmod a+r "$folder/model"/*
    rm -r "${folder:?}/${model:?}" "${folder:?}/${model:?}.tar.bz2"
fi
