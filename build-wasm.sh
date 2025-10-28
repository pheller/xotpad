#!/bin/bash
# Build script for xotpad WASM target

set -e

echo "Building xotpad for WebAssembly..."

# Check if wasm-pack is installed
if ! command -v wasm-pack &> /dev/null; then
    echo "Error: wasm-pack is not installed"
    echo "Install it with: cargo install wasm-pack"
    exit 1
fi

# Build the WASM module with x25.org DNS support
wasm-pack build \
    --target web \
    --out-dir www/pkg \
    --no-typescript \
    --features wasm,x25_org \
    --no-default-features

echo "✓ WASM build complete!"
echo ""
echo "Output directory: www/pkg/"
echo ""
echo "To test locally, run a web server in the www/ directory:"
echo "  cd www && python3 -m http.server 8080"
echo ""
echo "Note: You'll also need a websockify server to relay TCP connections."
echo "See www/WASM_SETUP.md for detailed instructions."
