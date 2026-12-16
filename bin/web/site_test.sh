#!/bin/sh
# Check the directory users publish, not just the generator's intermediates.
set -eu
cd "$1"
for file in engine.js engine_bg.wasm ui.js worker.js style.css NOTICES.txt; do
    test -s "$file"
done

# A reload must not mix old bindings, worker, Wasm or notices with a new UI.
version=$(sed -n 's/.*style\.css?v=\([0-9a-f]*\)".*/\1/p' index.html)
test -n "$version"
grep -Fq "ui.js?v=$version\"" index.html
grep -Fq "id=\"licenses\" href=\"./NOTICES.txt?v=$version\"" index.html
grep -Fq "href=\"./NOTICES.txt?v=$version\" download" index.html
grep -Fq "worker.js?v=$version\"" ui.js
grep -Fq "engine.js?v=$version\"" worker.js
grep -Fq "engine_bg.wasm?v=$version\"" worker.js

# Include transitive crates, the source-built allocator, compound licenses
# and generated data, but not host-only macros or test fixtures.
for entry in 'serde_json ' 'itoa ' 'wasm-bindgen-cli-support' 'dlmalloc ' \
    '(MIT OR Apache-2.0) AND Unicode-3.0' 'Copyright © 1991-2023 Unicode, Inc.' \
    'Rust standard library' 'Rust compiler-builtins' 'Rust libm' \
    'zmij original implementation' 'Copyright (c) 2025 Victor Zverovich' \
    'Unicode character, collation and emoji data' 'Unicode CLDR locale data' \
    'Unicode CLDR collation data' 'ICU4X calendar data' 'IANA time zone data' \
    'jillclimb — Apache-2.0' 'ECMA-402' \
    'Permission is hereby granted, free of charge'; do
    grep -Fq "$entry" NOTICES.txt || { echo "Missing notice: $entry" >&2; exit 1; }
done
if grep -E 'wasm-bindgen-macro|tests/conformance' NOTICES.txt; then
    exit 1
fi
