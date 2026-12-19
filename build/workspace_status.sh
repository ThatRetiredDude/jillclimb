#!/bin/bash
if commit=$(git rev-parse --verify HEAD 2>/dev/null); then
    printf 'STABLE_JILLCLIMB_COMMIT %s\n' "$commit"
fi
