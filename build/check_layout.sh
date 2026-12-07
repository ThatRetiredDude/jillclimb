#!/bin/sh
# Check rustfmt-formatted crate roots. Clippy checks module item ordering;
# rustfmt sorts within blocks. This checks the boundaries between those blocks.
set -eu

if [ "$#" -ne 2 ] || { [ "$1" != interpreter ] && [ "$1" != global ]; }; then
    echo "usage: $0 interpreter|global source.rs" >&2
    exit 2
fi

LC_ALL=C awk -v profile="$1" '
function fail(message) {
    print FILENAME ":" FNR ": " message
    failed = 1
}

# Require literal, unconditional inner attributes in the crate preamble.
# Put these before any multiline attributes or block comments.
/^[[:space:]]*$/ { separated = 1; next }
/^\/\// { next }
!items && /^#!\[.*\]$/ {
    if ($0 == "#![forbid(unsafe_code)]") safe = 1
    if ($0 == "#![no_std]") no_std = 1
    next
}
{ items = 1 }

# Only column-zero imports are in scope. Use crate::, self:: or super::
# for local modules, since an unqualified root could name a sibling crate.
/^(pub(\([^)]*\))? )?use / {
    path = $0
    sub(/^(pub(\([^)]*\))? )?use (::)?/, "", path)
    if (path ~ /^\{/) fail("start each import with one named root")
    if ($0 ~ /^pub/) group = 4
    else if (path ~ /^(alloc|core|std)(::|;| )/) group = 1
    else if (path ~ /^(crate|self|super)(::|;| )/) group = 3
    else group = 2

    if (group < previous)
        fail("expected platform imports, sibling crates, local imports, then re-exports")
    else if (previous && group > previous && !separated)
        fail("separate import groups with a blank line")
    previous = group
    separated = 0
}
END {
    if (profile == "global" && !safe) fail("missing #![forbid(unsafe_code)] in host crate preamble")
    if (profile == "interpreter" && !no_std) fail("missing #![no_std] in crate preamble")
    if (failed) exit 1
}
' "$2" >&2
