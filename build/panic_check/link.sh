#!/bin/bash
# Link only. Platform symbols and the exempted guards have placeholder addresses.
set -euo pipefail
export LC_ALL=C
nm=$1 ld=$2 out=$3 core=$4 builtins=$5 probe=$6 crate=$7
shift 7
entries=()
hosts=()
while (($#)); do
    case $1 in
        --root) entries+=("$2") ;;
        --host) hosts+=("$2") ;;
        *) break ;;
    esac
    shift 2
done
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Pair names in object order. Match full Rust paths and pass the actual
# mangled symbols to LLD, including the pinned sysroot's crate disambiguator.
names() {
    "$nm" --quiet --no-sort -gj --defined-only "$1" > "$tmp/raw"
    "$nm" --quiet --no-sort -gjC --defined-only "$1" > "$tmp/demangled"
    paste "$tmp/raw" "$tmp/demangled" > "$tmp/names"
}

symbol() {
    awk -F '\t' -v name="$1" '
        $2 == name { print $1; n++ }
        END { if (n != 1) { print "expected one definition of " name > "/dev/stderr"; exit 1 } }
    ' "$tmp/names"
}

names "$core"
# Rust emits these guards for polling a completed or panicked future.
# Exempting them can also hide a bad poll in the interpreter itself.
prefix=core::panicking::panic_const
completed=$(symbol "$prefix::panic_const_async_fn_resumed")
poisoned=$(symbol "$prefix::panic_const_async_fn_resumed_panic")
completed_flags=(--wrap="$completed" --defsym="__wrap_$completed=0")
poisoned_flags=(--wrap="$poisoned" --defsym="__wrap_$poisoned=0")
exceptions=("${completed_flags[@]}" "${poisoned_flags[@]}")

# No std, startup code or panic handler. All other unresolved references
# fail the link. Never execute or publish the resulting ELF file.
flags=(--fatal-warnings --gc-sections)
for platform in rust_eh_personality _Unwind_Resume memcmp bcmp memcpy memmove memset; do
    flags+=(--defsym="$platform=0")
done
link() {
    "$ld" "${flags[@]}" -e "$1" "${@:2}" "$probe" "${hosts[@]}" "$core" "$builtins" -o "$tmp/elf"
}

# Require the expected error specifically. A missing root or an unrelated
# linker failure must not satisfy a negative control.
reject() {
    if link "$@" > "$tmp/log" 2>&1; then
        echo "expected a panic handler dependency from $1" >&2
        exit 1
    fi
    if [[ $(grep 'error:' "$tmp/log") != 'ld.lld: error: undefined symbol: __rustc::rust_begin_unwind' ]]; then
        cat "$tmp/log" >&2
        exit 1
    fi
}

if (($# == 0)); then
    dropped=$(symbol "$prefix::panic_const_async_fn_resumed_drop")
    reject "$dropped" "${exceptions[@]}"
    names "$probe"
    clean=$(symbol "$crate::clean")
    async=$(symbol "$crate::async_clean")
    link "$clean"
    reject "$async" "${completed_flags[@]}"
    reject "$async" "${poisoned_flags[@]}"
    link "$async" "${exceptions[@]}"
    for name in async_bad bounds overflow through_core explicit; do
        root=$(symbol "$crate::$name")
        reject "$root" "${exceptions[@]}"
    done
else
    # Keep every emitted external function and static, including code outside
    # the facade. Also require each entry point that instantiates generic APIs.
    "$nm" --quiet --export-symbols "$@" > "$tmp/globals"
    test -s "$tmp/globals"
    sed 's/^/--undefined=/' "$tmp/globals" > "$tmp/roots"
    names "$probe"
    for name in "${entries[@]}"; do
        root=$(symbol "$crate::$name")
        echo "--undefined=$root" >> "$tmp/roots"
    done
    echo "Checking $# interpreter archives and $(wc -l < "$tmp/roots") roots" >&2
    if ! link "$root" "${exceptions[@]}" @"$tmp/roots" "$@" '--why-live=*panicking*' > "$tmp/log" 2>&1; then
        # Keep the reference chains readable across hundreds of archives.
        sed -E '/\(no section\)/d; /^>>> in live section:/d; s@[^ ]*\.rlib\([^)]*\):@@g' "$tmp/log" >&2
        exit 1
    fi
    # A library that defines its own handler could otherwise make the link pass.
    "$nm" --defined-only -jC "$tmp/elf" > "$tmp/linked"
    if grep -Fxq '__rustc::rust_begin_unwind' "$tmp/linked"; then
        echo "the interpreter supplied a panic handler" >&2
        exit 1
    fi
fi
touch "$out"
