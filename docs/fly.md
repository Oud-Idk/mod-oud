# Deploying on Fly.io

Two Fly apps replace the VPS compose stack. Postgres is Supabase, Redis is
Upstash, so no database Machines and no volumes.

| Compose service | Fly |
|---|---|
| `bot-shard-0/1` + `web` (same binary) | app `mod-oud`, one Machine, `RUN_BOT=true RUN_WEB=true`, `TOTAL_SHARDS=1` |
| `dashboard` | app `mod-oud-dashboard`, one Machine, autostops when idle |
| `db`, `redis` | Supabase Postgres and Upstash Redis, via secrets |
| `ml-inference` | not deployed; `ENABLE_HEAVY_FEAT=false` |
| `cloudflared` | not needed; Fly terminates HTTPS on `*.fly.dev` |

Region is `sin` (Singapore) in both `fly.toml` files. If Supabase/Upstash
live elsewhere, change `primary_region` in both files to match them: every
DB/Redis query pays the cross-region latency otherwise. Apps are already
created (`fly apps create` done); deploys create the Machines.

## Cost on the free tier

With a card on file the personal org gets $5/mo of usage. Machines in `sin`
carry a 1.269x regional multiplier.

- Backend, `shared-cpu-1x` 512MB, always on: ~$4.68/mo
  ($2.19 base + 256MB extra RAM at $6/GB, times 1.269).
- Dashboard, `shared-cpu-1x` 512MB, autostop: $5.57/mo if it ran 24/7, but
  it only bills while running, so roughly $0.25/mo at an hour a day plus a
  small stopped-rootfs charge.

Expected total is right around the $5 credit. If the bill creeps over,
`fly scale memory 256 -a mod-oud` drops the backend to ~$2.78/mo, or move
both apps to a 1.0x region such as `iad` (backend 512MB then ~$3.69/mo).

The backend must never autostop: the Discord gateway is outbound only, so
nothing would wake it. That is `auto_stop_machines = 'off'` in `fly.toml`.
The dashboard autostops and cold-starts on the next request.

## One-time setup

1. Supabase connection URI: Project Settings, Database, Connection
   string. Prefer the **Session pooler** (port 5432), not the Transaction
   pooler (6543): sqlx prepares statements, which transaction pooling
   breaks. The direct URI also works. Keep `?sslmode=require` if present.
   Note the bot pool allows up to 25 connections; if the pooler complains,
   use the direct URI.
2. Upstash Redis URL: from the database details page, the `rediss://` URL
   (endpoint port 6379, TLS). Pick a region near `sin` when creating it.
3. Put both URLs in `.env.fly` (gitignored) or export them:

   ```bash
   FLY_DATABASE_URL='postgres://...' FLY_REDIS_URL='rediss://...' scripts/fly-secrets.sh
   ```

   The script copies the remaining keys from `.env` and
   `dashboard/.env.local` into Fly secrets for both apps. It fails listing
   any required key it cannot find. Optional keys absent locally (Spotify,
   GIPHY, TMDB, ...) stay unset and those features no-op, same as locally.
4. Discord developer portal: add the OAuth2 redirect
   `https://mod-oud-dashboard.fly.dev/api/auth/callback/discord` to the
   dashboard's Discord application, or login will fail.

## Deploy

CI already builds both images to GHCR on every push to main (`latest` plus
`sha-<full commit>`). Prefer deploying that image over a Fly remote build:
the remote builder hung at "Waiting for depot builder" indefinitely, while
the GHCR image pulls directly (slowly on first pull, then cached):

```bash
fly deploy --ha=false --image ghcr.io/oud-idk/mod-oud-backend:sha-<full commit>
```

Dashboard has no build-arg surprises from GHCR only if the repo variable
`NEXT_PUBLIC_BACKEND_URL` points at the Fly backend, so build it from
`dashboard/` as below, which bakes the right values from `fly.toml`:

```bash
cd dashboard && fly deploy --ha=false     # then the dashboard
```

Fallback, building on Fly's remote builder instead of GHCR:

```bash
fly deploy --ha=false                     # repo root: the backend
```

Each directory has its own `fly.toml` and `.dockerignore`, and the
dashboard's `NEXT_PUBLIC_*` values are baked in from its `[build.args]` at
image build time. Backend first: migrations run on its boot via
`RUN_MIGRATIONS=true`. First backend build is slow:
cargo-chef on the remote builder, with the cargo cache mounts in the
`Dockerfile` speeding up later builds.

## Verify

```bash
fly status -a mod-oud
fly logs -a mod-oud            # migrations applied, gateway shard online
curl https://mod-oud.fly.dev/health
fly apps open -a mod-oud-dashboard
```

Then check the bot is online in Discord and that dashboard login works.
If the backend logs a Postgres SSL or pool error, recheck the Supabase
URI (session pooler vs transaction pooler, `sslmode`) first.

## Day to day

- Deploy: `fly deploy` in the app's directory.
- Logs: `fly logs -a <app>`.
- Rollback: `fly releases -a <app>`, then `fly deploy --image <previous image>`.
- Resizing: `fly scale memory 1024 -a mod-oud` (costs more, see above).
- Secrets: re-run `scripts/fly-secrets.sh`, then `fly deploy` both apps.
- Custom domains: `discord-api.solartuff.co.id` (backend) and
  `discord.solartuff.co.id` (dashboard) are live behind the Cloudflare
  proxy. Each has a Fly Let's Encrypt cert issued via the `_fly-ownership`
  TXT records (`app-y2wj1dj` and `app-z293owz`); their A/AAAA contents in
  Cloudflare point at the apps' Fly IPs with the proxy on. Cloudflare SSL
  mode is Full (strict). `DOMAIN` in the root `fly.toml` is the dashboard
  domain (verification and report links), `API_DOMAIN` is the API domain
  (WebSub callbacks), and the `NEXT_PUBLIC_BACKEND_URL` repo variable
  uses the API domain;
  `dashboard/fly.toml` carries the dashboard domain in `AUTH_URL` and
  `NEXT_PUBLIC_SITE_URL`. `CORS_ORIGINS` allows both dashboard origins.
  If the dashboard cert ever stalls in "Issuing", start its Machine
  (`fly machine start`) and recheck: the ACME HTTP-01 challenge cannot
  complete while Fly Proxy has it autostopped.
