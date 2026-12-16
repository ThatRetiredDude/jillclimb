#!/bin/bash
# Both exports must work without the checkout or crates.io. Only the local
# workspace may contain interpreter sources, dependencies and generated data.
set -euo pipefail
export CARGO_HOME="$TEST_TMPDIR/home"
export RUSTC="$PWD/$4"
export RUSTFLAGS="--sysroot=${RUSTC%/bin/rustc}"
cargo="$PWD/$3"
cp -RL "$1" "$TEST_TMPDIR/source"
cp -RL "$2" "$TEST_TMPDIR/placeholders"
cd "$TEST_TMPDIR"
chmod u+w source placeholders

if [[ ${5:-} == --dry-run ]]; then
    # Cargo needs a registry even for a dry run. Keep both the publish target
    # and the lookup of packaged dependencies on an empty, local Git index.
    git init -q -b master index
    echo '{"dl":"file:///unused","api":"file:///unused"}' > index/config.json
    git -C index add config.json
    git -C index -c user.name=Test -c user.email=test@localhost commit -qm 'Empty registry'
    export CARGO_REGISTRIES_REHEARSAL_INDEX="file://$PWD/index"

    # Only the disposable copy may opt in to the test registry.
    sed 's/^publish = false$/publish = ["rehearsal"]/' source/Cargo.toml > Cargo.test
    mv Cargo.test source/Cargo.toml
    for workspace in source placeholders; do
        "$cargo" publish --workspace --dry-run --registry rehearsal \
            --config 'source.crates-io.replace-with="rehearsal"' \
            --manifest-path "$workspace/Cargo.toml"

        # --workspace can succeed while skipping every publish = false member.
        for dir in "$workspace"/crates/*; do
            test -f "$workspace/target/package/${dir##*/}"-*/Cargo.toml.orig || {
                echo "Cargo did not verify $dir" >&2
                exit 1
            }
        done
    done
    exit 0
fi

"$cargo" check --quiet --offline --workspace --manifest-path source/Cargo.toml
"$cargo" tree --offline --workspace --manifest-path placeholders/Cargo.toml --prefix none > packages
stub=$(<placeholders/crates/jillclimb/lib.rs)
for dir in source/crates/*; do
    name=${dir##*/}
    echo "$name v0.0.0-reserved.0"
    [[ $(<"placeholders/crates/$name/lib.rs") == "$stub" ]]
done | sort > expected
sed '/^$/d; s/ (.*$//' packages | sort > actual
diff -u expected actual

grep -Fx 'publish = false' source/Cargo.toml
for engine in jillclimb willclimb; do
    grep -Fx "$engine = { path = \"../$engine\", version = \"=0.0.0\" }" source/crates/jillclimb_extension_wasm/Cargo.toml
    grep -Fx 'publish.workspace = true' "source/crates/$engine/Cargo.toml"
done
test -z "$(find placeholders/crates -type f ! -name Cargo.toml ! -name README.md ! -name lib.rs)"
