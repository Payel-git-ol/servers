#!/usr/bin/env bash
if [[ ! -s dist/index.html ]]; then
    echo "Build dist/index.html before deploying" >&2
    exit 1
fi
