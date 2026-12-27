# Deployment

One Docker image holds Kyeeper's server binary and the built UI. It runs as a Compose stack on the
homelab Docker host, public at `https://finance.kye.dev` and `https://kyeeper.kye.dev` through one Cloudflare tunnel:

```
browser → Cloudflare Access (Auth0) → tunnel → finances:8080 (its own Auth0 login) → SQLite, encrypted
                                      LAN scripts → host port 8082 (internal API, TLS + key)
SQLite → hourly snapshot → the homelab's restic run
```

The server checks Cloudflare Access's token on every request, so reaching port 8080 some other way
gets nothing but the health checks and the [webhooks](#webhooks), which check a signature instead.

Both names use the same Access application, login provider and database. Login and Plaid return to
the address where the user started. The browser keeps sessions, icon choices and notification
permissions separately for each address. Existing bookmarks and Home Screen installs keep working.

## Before the first deploy

1. **Auth0, once for all apps.** Every app logs in through one shared Auth0 application, which gives
   single sign-on across them. In the dashboard, its **Allowed Callback URLs** must include
   `https://*.kye.dev/auth/callback`. Nothing else is needed per app.
2. **The admin `.env`.** `vault-sync sync` fetches it from Bitwarden: see [Secrets](#secrets).
   It also needs the Plaid credentials: see [`plaid.md`](plaid.md).
3. **Other credentials.** `CLOUDFLARE_API_TOKEN` (Tunnel, Access and DNS: Edit) and
   `CLOUDFLARE_ACCOUNT_ID` in your shell, an AWS session for the Terraform state
   (`aws-login`), the registry password in `~/.registry-push`, and the Docker host in `~/.stack-sync.toml`.
4. **Infrastructure.** `just infra-plan`, then `just infra-deploy`. It applies the Terraform and
   writes the stack's settings and secrets, `infra/stack.env` and `infra/secrets.env`.
5. **The Docker host** needs the external network `monitoring` (homelab's uptime-kuma stack creates
   it) and host port 8082 free.
6. **Deploy.** `just deploy`.
7. **Log in** at either address. Access sends you to Auth0 if you aren't signed in. The
   server then sends any page opened without a session through the app's own login, which goes
   through silently.

**The first person to log in becomes the owner**, whom the internal API acts as. Anyone with an
account in the Auth0 tenant can log in, so do it yourself right after the first deploy.

After that, `just deploy` is all a release takes, with no AWS session: also when it adds or changes a
secret in `.env`. `just redeploy` skips the image build.

Open copies of the app, also on a phone's home screen, load the new version by themselves:
see [New versions](design.md#new-versions). An iPhone keeps the [Home Screen icon](design.md#logo)
from installation. To change it, choose the icon in Safari under Accounts → App icon for the current
mode and add Kyeeper to the Home Screen again.

**Infrastructure changes are a step of their own, before the deploy.** `aws-login`, `just infra-plan`
and `just infra-deploy` are needed only:

- after a change to `infra/*.tf` or to a `TF_VAR_*` in `.env`
- after changing the tunnel or the Access application in Cloudflare's dashboard

`just deploy` doesn't notice that such a change is waiting. It asks for `aws-login` itself only when
`infra/stack.env` or `infra/secrets.env` is missing or lacks a Terraform output, as in a new checkout.

## Secrets

```
Bitwarden ⇄ vault-sync ⇄ .env ─┐
                               ├→ infra/deploy ─→ infra/secrets.env → /etc/finances/secrets on the host → /run/secrets in the containers
Terraform outputs ─────────────┘              └→ infra/stack.env → stack-sync → the stack's .env on the host (settings only)
```

- **`.env`** (gitignored) is the admin file: the app's own secrets and the Terraform
  inputs. Bitwarden Secrets Manager holds the shared copy, and `.vault-sync.toml` maps
  the two.
- **`infra/secrets.env`** (gitignored) holds the secrets the stack gets. `just deploy` writes each to a
  file of its own in `/etc/finances/secrets` on the Docker host's own disk, readable only by the
  containers' user (and root). They must never be under `/mnt/app_config`: another container mounts all
  of it as root, Samba shares it and restic copies it.
- **`infra/stack.env`** (gitignored) holds the settings, which aren't secret. stack-sync copies it into
  the stack's directory, which is under `/mnt/app_config`. Its `SECRETS_VERSION` changes with any
  secret, so that Compose recreates the containers.
- **In the containers**, Compose mounts the secrets as files in `/run/secrets`, which the server
  reads at startup, so `docker inspect` doesn't show them.

`infra/deploy` derives both files from the Terraform outputs and allowlists of names from `.env`; never
edit them by hand. A rebuild takes the names from `.env` afresh and keeps the Terraform outputs the files
already have, which only `just infra-deploy` replaces.

`vault-sync sync` fetches `.env` (it replaces the local file), and `vault-sync push` uploads it after
an edit (it replaces the whole Bitwarden secret, so sync first). Both use the token in `~/.bws`. If
the secret is ever lost, `cp .env.example .env` and `just secrets .env` make a new one, which
can't open the database or its backups: see [Encryption](#encryption).

**Adding a secret for the server:** add it to `.env` and push it, add it to `secrets:` in
`infra/compose.yaml` (in the service and at the top level), and add its name to `from_env` in
`infra/deploy`. The server sees it as an environment variable, `my_key` as `MY_KEY`.

## Who gets in

Anyone who can log in through Auth0, each as a user of their own with their own data. There is no list
of emails: Cloudflare Access lets every Auth0 login through, and the server makes a user for each new
one, keyed by its Auth0 id. The Auth0 tenant therefore decides who gets in, and its sign-up must stay
off.

Deleting or blocking someone in Auth0 stops their next login. To cut off live sessions at once,
rotate `SESSION_KEY`, which logs everyone out.

An app that needs its own login rules, such as passkeys only, should have an Auth0 tenant of its own.

## Configuration

Environment variables, or files in `/run/secrets` named after them in lower case.

| Variable | Default | Purpose |
|---|---|---|
| `DATABASE_PATH` | `/data/finances.db` in the image | the SQLite file |
| `DATABASE_ENCRYPTION_KEY` | required (oidc) | encrypts the SQLite file and every copy of it: see [Encryption](#encryption) |
| `SNAPSHOT_DIR` | `/data/backup` in the image | where the snapshot for restic goes; empty: off |
| `SNAPSHOT_INTERVAL_SECS` | `3600` | how often; the first is taken at startup |
| `BIND` | `0.0.0.0:8080` | the public listener |
| `UI_DIR` | `/usr/share/finances/ui` in the image | the built UI; unset: API only |
| `AUTH_MODE` | `oidc` | `none`: no login, loopback `BIND` only, for development |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID` | required (oidc) | the login provider |
| `OIDC_CLIENT_SECRET` | optional | unset: a public client (PKCE only) |
| `PUBLIC_URL` | required (oidc) | the callback is `${PUBLIC_URL}/auth/callback` |
| `PUBLIC_ALIAS_HOST` | unset | second HTTPS hostname, e.g. `kyeeper.kye.dev`, also with `/auth/callback` |
| `ACCESS_TEAM_DOMAIN`, `ACCESS_AUD` | required (oidc) | whose Cloudflare Access tokens to accept |
| `SESSION_KEY` | required (oidc) | seals the session cookie |
| `INTERNAL_BIND` | unset (off) | the internal API's listener |
| `INTERNAL_API_KEY` | required with `INTERNAL_BIND` | its bearer key |
| `INTERNAL_TLS_KEY` | required unless `INTERNAL_BIND` is loopback | its TLS key, which clients pin |
| `PLAID_ENV` | unset (Plaid is off) | `sandbox` or `production`; needs `PUBLIC_URL` too |
| `PLAID_CLIENT_ID`, `PLAID_SECRET` | required with `PLAID_ENV` | Plaid's credentials for that environment |
| `PLAID_TOKEN_KEY` | required with `PLAID_ENV` | seals the Plaid access tokens and the [webhooks](#webhooks)' secrets in the database; without it, no webhook can be made |
| `ANTHROPIC_API_KEY` | unset (Claude is off) | Claude looks for merchants' logos: see [Claude](#claude) |
| `WEBHOOK_ORIGIN` | `http://` and `BIND` | the start of webhooks' addresses: see [Webhooks](#webhooks) |
| `LOG_FORMAT`, `RUST_LOG` | `json`, `info` in the image | |

To rotate a generated secret:
`cargo run -p finances-server -- secrets init --env-file .env --rotate NAME`, then `vault-sync push`,
`just deploy-env` and `just redeploy`. Rotating `SESSION_KEY` logs everyone out.
`PLAID_TOKEN_KEY` can't be rotated: the bank logins stored under it would have to be linked again, and the webhooks' secrets saved again.
`DATABASE_ENCRYPTION_KEY` can't either: the database and its backups couldn't be opened any more.

## Claude

With a key, the dialog that chooses a merchant's logo offers "Ask Claude to find it"
([`transactions.md`](transactions.md#logos)). A click sends Claude that merchant's name and nothing
else. It costs 1 to 3 cents, mostly for the web searches ($10 per 1,000, at most three per click), and
every user's clicks are billed to the one key.

1. Make a key in the [Claude Console](https://platform.claude.com/settings/keys). A Claude subscription
   isn't enough by itself: other apps can't use its login. Max, Ultra and Team include monthly API credits,
   claimed in Claude's settings under Billing > API credits, which links a Console organization. With
   Pro, buy credits in the Console.
2. Put it in `.env` as `ANTHROPIC_API_KEY`, then `vault-sync push`, `just deploy-env` and
   `just redeploy`. `just dev` picks it up by itself.

To turn it off, blank the line and do the same.

## Webhooks

A webhook is an address where another service sends something to Kyeeper. The user makes them on `/accounts`,
under **Webhooks**, and picks a **receiver** for each, which decides what happens with what arrives:

| Receiver | What it does |
|---|---|
| Amazon orders | turns Amazon's emails, sent by Pigeon, into notes ([`transactions.md`](transactions.md#notes-from-amazon)) |
| Debug | keeps the last 50 requests as they were sent, and does nothing else with them |

**Connecting Pigeon**, the mail app on the same Docker host:

1. On `/accounts`, make a webhook with the receiver "Amazon orders", and copy its address. It's on the
   `monitoring` network (`WEBHOOK_ORIGIN` in the compose file), so the emails never leave the host.
2. In Pigeon, under Settings > Webhooks, add one with that address and "Full email (HTML)". The HTML is what
   the receiver falls back to when Amazon changes the subject or the text.
3. Pigeon shows its secret once. Paste it into the webhook's form in Kyeeper and save.
4. Send a test from Pigeon. It should be answered with 204.
5. Only then switch the webhook on in the rule that matches Amazon's emails. Order confirmations and
   shipments are the ones that count, and deliveries, refunds and the rest are skipped.
6. For notes on older purchases, use "Send past emails…" on that rule.

**Secrets are in the database**, not in `.env`: sealed with `PLAID_TOKEN_KEY` and bound to their webhook.
The server never sends one back. Losing that key means saving them again.

Requests are signed the way [Standard Webhooks](https://www.standardwebhooks.com) describes: HMAC-SHA256 over
the id, the time and the body. The signature takes the place of Cloudflare Access on these addresses alone,
and from outside, Access still blocks them. A request signed more than 5 minutes ago is refused. One that was
already handled changes nothing, and neither does an email that Pigeon sends again under a new id. Pigeon's
side is in its repo, in `docs/webhooks.md`. After a new secret in Pigeon, the old one works for another 24
hours.

| Answer | Why |
|---|---|
| 204 | done, or nothing to do |
| 401 | the signature is wrong or too old, or the secret isn't saved yet |
| 404 | the webhook was deleted |
| 422 | Debug: a request over 2 MB, which isn't kept. Amazon: an order confirmation or shipment without items, or without an order number and total: Amazon probably changed its layout, and `crates/server/src/amazon.rs` needs a look |

**Failures are on `/accounts`.** Opening a webhook lists the signed requests of the last 30 days that its
receiver couldn't process, each with the email's subject and the reason (`webhook_failures`). One goes when
it's sent again and works. Requests with a wrong signature aren't listed, because anyone can send those, but
Pigeon shows them as failed on its side.

Pigeon tries again after any answer but a 2xx, for about 21 hours, and then notifies its user. The server's
log has the reason, without anything from the email. Its guide suggests a 2xx for an email that can't be
used. Kyeeper answers 422 on purpose, so that Pigeon keeps it and can send it again once the receiver is fixed.
A past email that can't be read gets 204, and is listed too.

**The debug receiver shows what a service sends** before there is a receiver for it. It takes any signed
request, also a test or one that isn't about an email, and stores it whole (`webhook_requests`). Opening the
webhook on `/accounts` lists them, and each opens as the JSON that was sent. To read them from here:

```sh
scripts/api prod GET /api/webhooks                # each webhook, with its `requests`
scripts/api prod GET /api/webhooks/requests/ID    # one request's body
```

They are someone's real emails: keep them out of the repo and its tests, and ask kyeotic before sending them
to another service. An agent that reads them sends them to its model. Deleting the webhook deletes them, but
older backups still have them.

To add a receiver, look at real requests with the debug one first. Then add it to `Receiver` in
`crates/api/src/webhooks.rs`, and the compiler points to the places that need it: its text in the UI and its
handler in `crates/server/src/http/webhooks.rs`.

## The stack

`infra/compose.yaml`: `init-data` (makes the data directory writable by the image's user), `finances`
and `tunnel`. `just redeploy` checks that the image and the network are there and writes the secrets to
the host. Then stack-sync copies the compose and env files there and restarts what changed.

The admin `.env` never reaches the host. `infra/deploy` refuses to write its two files unless its
allowlists match the settings and secrets the compose file uses, so nothing gets there by accident. A setting
that isn't secret goes straight in the compose file's `environment:`.

`just deploy` rebuilds both when one is older than `.env`, the compose file or `infra/deploy`.

Uptime Kuma can watch `http://finances:8080/readyz` over the `monitoring` network.

## Backups and restore

The server writes a consistent copy of the database to `/mnt/app_config/finances/backup/finances.db` every
hour. The homelab's restic run (`infra/restic/profiles.yaml` in the homelab repo) picks it up at
04:00 with the rest of `/tank/apps`. If the disk is lost, so is everything since that run: up to
about a day. Restic keeps the latest daily copy and the last two weekly ones, so a mistake noticed
later than that can't be undone in detail.

Never back up or restore the live file itself: a copy taken mid-write can be corrupt. Restic has one
too, since it copies the whole directory; ignore it. `just drill` tests the snapshot and the restore.

**Restoring.** Get `/tank/apps/finances/backup/finances.db` from restic on the Proxmox host, or use the
snapshot on the disk if it's still good. Then on the Docker host, in the stack's directory:

1. Copy the snapshot somewhere outside `backup/`: a running server overwrites it.
2. `docker compose stop`
3. Move `finances.db`, `finances.db-wal` and `finances.db-shm` out of `/mnt/app_config/finances`.
4. Copy the snapshot to `/mnt/app_config/finances/finances.db`.
5. `docker compose up -d`

The snapshot opens only with the `DATABASE_ENCRYPTION_KEY` it was made with. One from before the encryption works
too: the server encrypts it at startup.

**Before a risky change**, `just prod-backup NAME` keeps a copy in `/mnt/app_config/finances/named` and
one in `target/local/backups`. Restore it like a snapshot.

`just prod-sync` replaces the local development database with a copy of production's. The copy is
encrypted too, so the local `.env` needs production's `DATABASE_ENCRYPTION_KEY`.

## Encryption

SQLCipher encrypts the whole database file with `DATABASE_ENCRYPTION_KEY`: every table and index, and the WAL. The
snapshots, restic's copies, the named backups and what `just prod-sync` fetches are encrypted with the
same key. A database from before the key is encrypted the first time the server starts with one.

**Don't lose `DATABASE_ENCRYPTION_KEY`.** Without it, the database and every backup are gone. It's in
Bitwarden with the rest of `.env`.

It protects the data from whatever can read the file but not the key: other containers, the Samba share,
a copied backup, a removed data disk. It doesn't protect it from root on the Docker host, a container that
controls Docker (Arcane), or someone who takes the whole server, since the key is on its system disk.

Other SQLite tools can't open the file. For a look at the local one, `finances copy --plain` makes a
readable copy (delete it afterwards):

```sh
(set -a; . ./.env; DATABASE_PATH=target/local/finances.db target/debug/finances copy --plain /tmp/look.db)
```

Litestream can't replicate an encrypted database, so the hourly snapshot and restic are the only backup.
