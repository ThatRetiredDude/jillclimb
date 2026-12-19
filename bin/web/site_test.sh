#!/bin/sh
# Check the directory users publish, not just the generator's intermediates.
set -eu
# Serve the selected summary verbatim, never a stale report from another build.
cmp "$2" "$1/conformance.json"
if [ "$#" -eq 4 ]; then
    "$3" "$4" "$1"
fi
cd "$1"
for file in engine.js engine_bg.wasm ui.js dom.js elements.js window.css trail.js worker.js checkpoint.js jsx.js meriyah.min.mjs style.css NOTICES.txt atlas.js atlas.css landscape.css; do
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
grep -Fq "dom.js?v=$version\"" ui.js
grep -Fq "window.css?v=$version\"" ui.js
grep -Fq "atlas.js?v=$version\"" ui.js
grep -Fq "atlas.css?v=$version\"" ui.js
grep -Fq "landscape.css?v=$version\"" ui.js
grep -Fq "trail.js?v=$version\"" dom.js
grep -Fq "elements.js?v=$version\"" dom.js
grep -Fq "engine.js?v=$version\"" worker.js
grep -Fq "engine_bg.wasm?v=$version\"" worker.js
grep -Fq "jsx.js?v=$version\"" worker.js
grep -Fq "checkpoint.js?v=$version\"" worker.js
grep -Fq "meriyah.min.mjs?v=$version\"" jsx.js

# Both builds include the comparison, even without a conformance report.
grep -Fq 'href="#compare"' index.html
grep -Fq 'As of <time datetime=' index.html
grep -Fq '<th scope="col">Engine / version</th>' index.html
grep -Fq '<th scope="col">Language / memory safety</th>' index.html
grep -Eq 'jillclimb<small>Commit <code>([0-9a-f]{8}|unknown)</code>' index.html
grep -Fq 'Mark and compact<small>Automatic under memory pressure</small>' index.html
grep -Fq 'Idle realm<small>Full collection before each save</small>' index.html
test ! -e stable-status.txt
grep -Fq '<th scope="col">Guest Wasm</th>' index.html
grep -Fq '<th scope="col">Engine as Wasm</th>' index.html
for view in runtime embedding; do
    grep -Fq "aria-controls=\"compare-$view\"" index.html
    grep -Fq "<table aria-labelledby=\"engines-title ${view}-view\">" index.html
done

# The dialog lists the project first and includes the source-built standard library.
test "$(sed -n '/^  /{p;q;}' NOTICES.txt)" = '  jillclimb — Apache-2.0'
grep -Fxq '  Rust standard library — MIT' NOTICES.txt
grep -Fxq '  React — MIT' NOTICES.txt
grep -Fxq '  react-reconciler — MIT' NOTICES.txt
grep -Fxq '  scheduler — MIT' NOTICES.txt
grep -Fxq '  Meriyah — ISC' NOTICES.txt
