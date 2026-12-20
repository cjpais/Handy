#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

bun run tsc --noEmit
bun run check:translations
bun run check:color-fallbacks
bun run check:model-languages
bun run check:catalog
bun run test:keyboard
bun run lint
