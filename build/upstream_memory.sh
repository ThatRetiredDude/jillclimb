#!/bin/bash
# The capacity rule extracts only the smallest enclosing cgroup v2 maximum.
# No host identifiers or membership paths enter the test runfiles.

cgroup_maximum() {
    local LC_ALL=C root=$1 membership=$2 path group controllers value minimum=max
    local -a lines
    mapfile -t lines < "$membership" || return 1
    [[ ${#lines[@]} == 1 && ${lines[0]} == 0::/* ]] || return 1
    group=${lines[0]#0::/}
    if [[ -n $group ]]; then
        case /$group/ in *//*|*/./*|*/../*) return 1;; esac
    fi
    path=${root}${group:+/$group}
    while :; do
        controllers=$(< "$path/cgroup.controllers") || return 1
        if [[ -e $path/memory.max ]]; then
            value=$(< "$path/memory.max") || return 1
            if [[ $value != max ]]; then
                [[ $value =~ ^(0|[1-9][0-9]*)$ ]] || return 1
                # Compare canonical decimals without signed shell arithmetic.
                if [[ $minimum == max || ${#value} -lt ${#minimum} ||
                      ( ${#value} -eq ${#minimum} && $value < $minimum ) ]]; then
                    minimum=$value
                fi
            fi
        elif [[ -e $path/memory.current ||
                ( $path != "$root" && " $controllers " == *" memory "* ) ]]; then
            return 1
        fi
        [[ $path == "$root" ]] && break
        path=${path%/*}
    done
    printf '%s\n' "$minimum"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    maximum=$(cgroup_maximum /sys/fs/cgroup /proc/self/cgroup 2>/dev/null) || maximum=unavailable
    printf 'STABLE_JILLCLIMB_CGROUP_MAX %s\n' "$maximum"
    # Stamp the report, not the binaries or the expensive per-shard actions.
    if commit=$(git rev-parse --verify HEAD 2>/dev/null); then
        printf 'STABLE_JILLCLIMB_COMMIT %s\n' "$commit"
    fi
fi
