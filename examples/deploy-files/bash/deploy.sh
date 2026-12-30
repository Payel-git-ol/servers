#!/usr/bin/env bash
if [[ ! -s dist/index.html ]]; then
    echo "Build dist/index.html before deploying" >&2
    exit 1
fi
mkdir -p public
cp dist/index.html public/index.html
test -s public/index.html
echo "Published public/index.html"
