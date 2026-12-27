# Kyeeper

A self-hosted personal finance app: one Rust server binary that serves a JSON API and a Leptos UI,
keeps its state in one encrypted SQLite file, and runs as a Docker Compose stack in the homelab behind a
Cloudflare tunnel, at `https://finance.kye.dev` and `https://kyeeper.kye.dev`.

Kyeeper is the product name. Kye is the dragon guarding the coins. Identifiers (crates, binary,
image, database, Terraform state key, paths on the host) use the repo's name, `finances`.

## Getting started

You'll need Rust (stable), [just](https://github.com/casey/just), and Docker for the deploy image.

```sh
just tools   # the wasm target and the pinned trunk
just dev     # http://127.0.0.1:18080, local database, no login
```

`just` lists every task. The everyday ones:

- `just check`: fmt, clippy, tests and the wasm build. Run it before committing: there is no CI.
- `just dev`: leave it running. It rebuilds and restarts itself when the UI, the server, a migration
  or `.env` changes; refresh the browser to see it, or come back to its tab after a moment. A failed build
  leaves the last good one running.
- `just dev-ui`, next to `just dev`: the UI on http://127.0.0.1:8080, where the browser refreshes itself
- `just stop`: stop this repo's local servers, in every worktree
- `just icons`: rebuild the dark Star Coin SVGs and the tab and Home Screen PNGs after editing the [app icons](docs/design.md#logo) (needs `rsvg-convert`)
- `just drill`: snapshot a database and restore it, end to end
- `just deploy`: build the image, push it to the homelab registry and redeploy the stack

### Trying a branch

Agent threads work on a branch each, in worktrees next to this checkout (`git worktree list`). To try
one here, with `just dev` running:

```sh
git switch --detach BRANCH   # just dev rebuilds; refresh the browser
git switch main              # go back
```

If the branch adds a migration, the local database keeps it after you go back. Replace the database
before trying another branch with a migration: `just stop`, `just prod-sync`, `just dev`.

## Layout

| Path | What |
|---|---|
| `crates/ui` | the UI (Leptos, client-side rendered, built by trunk): a file per page, and `ledger.rs`, the list of transactions they share; its colors and font are set at the top of `style.css`, and [`docs/design.md`](docs/design.md) has the reasons for how it looks and works |
| `crates/server` | the server: `http.rs` (routes), `auth.rs` (login), `store.rs` (database) |
| `crates/server/src/plaid.rs` | linking banks through Plaid ([`docs/plaid.md`](docs/plaid.md)) |
| `crates/server/src/logos.rs`, `web.rs`, `claude.rs` | merchants' logos: keeping them, looking for them on the web, asking Claude where they are ([`docs/transactions.md`](docs/transactions.md#logos)) |
| `crates/server/src/store/ledger.rs` | transactions from every source ([`docs/transactions.md`](docs/transactions.md)) |
| `crates/server/src/webhooks.rs`, `amazon.rs` | webhooks: signed requests from other services, and the receivers that process them ([`docs/deployment.md`](docs/deployment.md#webhooks)); notes from Amazon's emails ([`docs/transactions.md`](docs/transactions.md#notes-from-amazon)) |
| `crates/server/src/store/envelopes.rs`, `funding.rs` | envelopes, and the income that funds them ([`docs/envelopes.md`](docs/envelopes.md)) |
| `crates/server/src/store/spending.rs` | the accounts' balances, and what's safe to spend ([`docs/safe-to-spend.md`](docs/safe-to-spend.md)) |
| `crates/server/src/push.rs` | notifications for new charges ([`docs/notifications.md`](docs/notifications.md)) |
| `crates/api` | JSON types shared by the server and the UI |
| `crates/sql`, `crates/crypto` | a small SQL layer; authenticated encryption |
| `migrations/` | SQLite migrations, applied at startup |
| `infra/` | Terraform (Cloudflare tunnel and Access), the Compose stack, deploy scripts |
| `deploy/` | the Dockerfile |
| `scripts/` | local development, backups, the internal API client |

## Adding a feature

1. Put the request and response types in `crates/api`.
2. Add a migration in `migrations/`, register it in `MIGRATIONS` and write the queries in
   `crates/server/src/store.rs`.
3. Add a route in `api_routes()` in `crates/server/src/http.rs`. Taking `Sess` makes it need a login.
4. Call it from the UI with the helpers in `crates/ui/src/api.rs`, and add pages as routes in
   `crates/ui/src/main.rs`.

A new variable or secret for the server also needs an entry in `infra/compose.yaml` and in an
allowlist in `infra/deploy`; see [`docs/deployment.md`](docs/deployment.md#secrets).
