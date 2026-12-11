#!/usr/bin/env bash
set -euo pipefail

env_args=()
while IFS= read -r -d '' key && IFS= read -r -d '' value; do
  if [[ ! "$key" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
    printf 'Invalid environment variable name in secrets.yaml: %s\n' "$key" >&2
    exit 1
  fi
  env_args+=("${key}=${value}")
done < <(
  sops -d --output-type json secrets.yaml \
    | jq -j 'to_entries[] | if (.value | type) != "string" then error("non-string secret value for " + .key) else .key, "\u0000", .value, "\u0000" end'
)

if ((${#env_args[@]} == 0)); then
  printf 'No Cloudflare environment values were loaded from secrets.yaml\n' >&2
  exit 1
fi

exec env "${env_args[@]}" "$@"
