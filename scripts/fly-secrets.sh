#!/usr/bin/env bash
# Pushes Fly secrets for both apps from the local env files plus the
# Supabase/Upstash URLs. Values are never printed.
#
# Usage:
#   export FLY_DATABASE_URL='postgres://...'   # Supabase, see docs/fly.md
#   export FLY_REDIS_URL='rediss://...'        # Upstash
#   scripts/fly-secrets.sh
#
# Or put both variables in .env.fly (gitignored) and run the script.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ -f .env.fly ]]; then
  set -a; source .env.fly; set +a
fi
: "${FLY_DATABASE_URL:?Set FLY_DATABASE_URL to your Supabase connection URI (docs/fly.md)}"
: "${FLY_REDIS_URL:?Set FLY_REDIS_URL to your Upstash rediss:// URL}"

tmp_backend=$(mktemp); tmp_dash=$(mktemp)
trap 'rm -f "$tmp_backend" "$tmp_dash"' EXIT

# Last file wins: .env.prod overrides dashboard/.env.local and .env, so
# production deploys use the prod keys (DISCORD_TOKEN included), not local
# dev ones. DATABASE_URL/REDIS_URL are appended after collect, so the
# compose-internal values in .env.prod never reach Fly.
collect() {
  local out=$1; shift
  local keys=("$@") files=(.env dashboard/.env.local .env.prod)
  : > "$out"
  for key in "${keys[@]}"; do
    value=""
    for file in "${files[@]}"; do
      [[ -f $file ]] || continue
      found=$(sed -n "s/^${key}=//p" "$file" | tail -1)
      [[ -n $found ]] && value=$found
    done
    # Strip surrounding quotes and CR, matching dotenv parsing.
    value=${value%$'\r'}
    if [[ $value == \"*\" ]]; then value=${value:1:-1};
    elif [[ $value == \'*\' ]]; then value=${value:1:-1}; fi
    [[ -n $value ]] && printf '%s=%s\n' "$key" "$value" >> "$out"
  done
}

require() {
  local file=$1; shift
  for key in "$@"; do
    grep -q "^${key}=" "$file" || { echo "missing required secret: $key (not in .env, dashboard/.env.local, or .env.prod)"; exit 1; }
  done
}

collect "$tmp_backend" DISCORD_TOKEN GOOGLE_CLOUD_API_KEY SPOTIFY_CLIENT_ID \
  SPOTIFY_CLIENT_SECRET GENIUS_API_KEY GIPHY_API_KEY KLIPY_API_KEY TMDB_API_KEY \
  RAWG_API_KEY WORDNIK_API_KEY TURNSTILE_SECRET HCAPTCHA_SECRET \
  HCAPTCHA_SITE_KEY VERIFICATION_SECRET INTERNAL_API_SECRET
require "$tmp_backend" DISCORD_TOKEN GOOGLE_CLOUD_API_KEY
printf 'DATABASE_URL=%s\nREDIS_URL=%s\n' "$FLY_DATABASE_URL" "$FLY_REDIS_URL" >> "$tmp_backend"

collect "$tmp_dash" DISCORD_TOKEN AUTH_DISCORD_ID AUTH_DISCORD_SECRET AUTH_SECRET \
  PERMISSION INTERNAL_API_SECRET VERIFICATION_SECRET TURNSTILE_SECRET HCAPTCHA_SECRET
require "$tmp_dash" DISCORD_TOKEN AUTH_DISCORD_ID AUTH_DISCORD_SECRET AUTH_SECRET
printf 'DATABASE_URL=%s\nREDIS_URL=%s\n' "$FLY_DATABASE_URL" "$FLY_REDIS_URL" >> "$tmp_dash"

# --stage: nothing is deployed yet, and the next `fly deploy` applies them.
fly secrets import --stage -a mod-oud < "$tmp_backend"
fly secrets import --stage -a mod-oud-dashboard < "$tmp_dash"

echo "backend secrets:";    fly secrets list -a mod-oud | cut -d' ' -f1
echo "dashboard secrets:";  fly secrets list -a mod-oud-dashboard | cut -d' ' -f1
