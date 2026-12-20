#!/bin/sh
# Build and package a local release tarball into dist/
set -eu

cd "$(dirname "$0")/.."

os="$(uname -s | tr '[:upper:]' '[:lower:]')"
arch="$(uname -m)"
case "$arch" in
    x86_64|amd64)  arch="x86_64" ;;
    aarch64|arm64) arch="aarch64" ;;
esac

asset="lisc-${os}-${arch}.tar.gz"
cargo build --release --locked
mkdir -p dist
cp target/release/lisc dist/lisc
cp README.md dist/README.md
tar -czf "dist/${asset}" -C dist lisc README.md
rm -f dist/lisc dist/README.md
(cd dist && sha256sum lisc-*.tar.gz > SHA256SUMS.txt)
ls -lh "dist/${asset}" dist/SHA256SUMS.txt
