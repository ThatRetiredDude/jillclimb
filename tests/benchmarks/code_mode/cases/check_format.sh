#!/bin/sh
set -eu
rustfmt=$1
config=$2
shift 2
exec "$rustfmt" --check --config-path "$config" --config skip_children=true "$@"
