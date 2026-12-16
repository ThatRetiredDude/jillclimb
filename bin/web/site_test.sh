#!/bin/sh
# Check the directory users publish, not just the generator's intermediates.
set -eu
# Serve the selected summary verbatim, never a stale report from another build.
cmp "$2" "$1/conformance.json"
cd "$1"
for file in engine.js engine_bg.wasm ui.js worker.js style.css NOTICES.txt; do
    test -s "$file"
done

# A reload must not mix old bindings, worker, Wasm or notices with a new UI.
version=$(sed -n 's/.*style\.css?v=\([0-9a-f]*\)".*/\1/p' index.html)
test -n "$version"
grep -Fq "ui.js?v=$version\"" index.html
grep -Fq 'href="#conformance"' index.html
grep -Fq "href=\"./conformance.json?v=$version\" download" index.html
grep -Fq "id=\"licenses\" href=\"./NOTICES.txt?v=$version\"" index.html
grep -Fq "href=\"./NOTICES.txt?v=$version\" download" index.html
grep -Fq "worker.js?v=$version\"" ui.js
grep -Fq "engine.js?v=$version\"" worker.js
grep -Fq "engine_bg.wasm?v=$version\"" worker.js

# The dialog lists the project first and includes the source-built standard library.
test "$(sed -n '/^  /{p;q;}' NOTICES.txt)" = '  jillclimb — Apache-2.0'
grep -Fxq '  Rust standard library — MIT' NOTICES.txt
