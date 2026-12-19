#!/bin/bash
# Compile only this fixture on the resolved interpreter platform.
set -eu
rustc=$1 sysroot=$2 target=$3 name=$4 src=$5 out=$6
shift 6
status=0
trap 'rm -f "$out.rmeta"' EXIT
"$rustc" --sysroot="$sysroot" --target="$target" --crate-name="jillclimb_probe_$name" \
    --crate-type=lib --edition=2024 --emit=metadata --error-format=short \
    -o "$out.rmeta" "$@" "$src" 2>"$out" || status=$?

fail() {
    echo "unexpected rustc result for interpreter probe $src (exit $status)" >&2
    cat "$out" >&2
    exit 1
}

# Match each primary diagnostic, allowing a secondary label after its message.
# The compiler summary must account for every error, including unlocated ones.
IFS= read -r mode < "$src" || fail
line=0
count=0
while IFS= read -r text || [[ -n $text ]]; do
    if [[ $text == '//~^ ERROR '* ]]; then
        message=${text#'//~^ ERROR '}
        kind=error
        if [[ $message =~ ^(E[0-9]{4})' '(.*)$ ]]; then
            kind="error[${BASH_REMATCH[1]}]"
            message=${BASH_REMATCH[2]}
        fi
        [[ -n $message ]] || fail
        found=false
        while IFS= read -r diagnostic; do
            [[ $diagnostic == "$src:$line:"* ]] || continue
            diagnostic=${diagnostic#"$src:$line:"}
            diagnostic=${diagnostic#*: }
            if [[ $diagnostic == "$kind: $message" || $diagnostic == "$kind: $message: "* ]]; then
                found=true
                break
            fi
        done < "$out"
        "$found" || fail
        ((count += 1))
    elif [[ $text == '//~'* || ( $line != 0 && $text == '//@'* ) ]]; then
        fail
    fi
    ((line += 1))
done < "$src"

if [[ $mode == '//@ check-pass' && $count == 0 && $status == 0 && -s $out.rmeta ]]; then exit 0; fi
if [[ $mode == '//@ check-fail' && $count -gt 0 && $status == 1 ]] &&
    grep -q "^error: aborting due to $count previous error" "$out"; then exit 0; fi
fail
