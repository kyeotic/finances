# AGENTS.md

Guidance for agents working in this repository.

Kyeeper, a self-hosted personal finance web app in Rust: an axum server (`crates/server`) serves a JSON
API and a Leptos UI (`crates/ui`), keeps all state in one encrypted SQLite file, and runs as a Compose stack
in the homelab behind a Cloudflare tunnel, Cloudflare Access and its own OIDC login. The layout is
in `README.md`; deployment, configuration and backups are in `docs/deployment.md`. Update both when
you change what they describe.

## Commands

- `just check`: fmt, clippy with `-D warnings`, tests, wasm build. There is no CI, so run it before
  calling a change done.
- `just dev`: http://127.0.0.1:18080 on `target/local/finances.db`. It rebuilds and restarts itself on
  changes, so never stop it, or tell the user to, to pick one up: they refresh the browser.
  `just dev-status` lists what's running. The user's runs from the main checkout, so it doesn't show
  your branch. To see yours, build it in your worktree (`cargo build -p finances-server`, and
  `env -u NO_COLOR trunk build` in `crates/ui`: trunk rejects the `NO_COLOR=1` agent shells set) and
  serve it on a free port, with a database of its own:
  `env -i AUTH_MODE=none BIND=127.0.0.1:PORT UI_DIR=crates/ui/dist DATABASE_PATH=target/local/finances.db target/debug/finances serve`.
  Run it in the background and stop it by its PID before your turn ends: `just stop` stops the user's too.
- Don't run `just ui` or `trunk build` in a checkout where `just dev` runs: its page goes blank until
  the next change.
- `just drill` after touching `snapshot.rs` or SQLite pragmas.
- `just infra-validate` after touching `infra/*.tf`; it needs no credentials.
- `scripts/api prod|dev METHOD PATH [JSON-FILE|-]` calls the internal API as the owner. Against
  `prod`, anything but a GET changes production: only when asked to.
- trunk is pinned to 0.21.14, the version the Docker image builds with (`just tools` installs it).

## Rules

- **Work on a branch in a worktree of your own, not in the main checkout** (`/home/kyeotic/dev/finances`).
  That one stays on `main`, for the user. If you were started there, run
  `git worktree add -b NAME ../finances-NAME main` and work in that directory.
- **Commit finished work to your branch without asking, but don't merge it to `main`.** Commit once
  `just check` passes. If the work isn't finished, a check fails or the user said to hold it, don't
  commit, and say why. Then tell the user how to try it, in the main checkout:
  `git switch --detach NAME`, which a running `just dev` picks up, and `git switch main` to go back.
- **Shipping means deploying and merging to `main`, both, and only when the user says to ship.** Rebase
  your branch on `main` and run `just check`. Then, in the main checkout: `git switch --detach NAME`,
  `just deploy`, and once that succeeds `git switch main && git merge --ff-only NAME`. If the deploy
  fails, switch back to `main` without merging and report it. If that checkout has uncommitted changes
  or isn't on `main`, ask first. A deploy also releases what is on `main` and not live yet: say what.
  Afterwards run `git switch --detach` in your worktree and delete the branch, but keep the worktree:
  your thread can't start without it, and the user may still have questions. Pushing to GitHub isn't
  part of shipping and needs its own yes.
- **Read `docs/design.md` before changing the UI**, and of the pages it lists, only those for the area
  you change. Update them when a design choice changes.
- **The product is "Kyeeper" and the dragon is Kye. Identifiers use `finances`** (crates, binary,
  image, database, state key, cookies, host paths). Both `finance.kye.dev` and `kyeeper.kye.dev` serve it.
- **Never read or print a secret.** Not `.env`, not `infra/secrets.env`, not `/etc/finances/secrets` on
  the Docker host, not a container's environment.
  List names with `sed 's/=.*//' FILE`.
- **Never use real data as test data.** The repo is public. Amounts, dates, merchants, items, order numbers,
  account digits and email text in tests, fixtures, docs, screenshots and commit messages are made up, also
  when a test reproduces something that happened with real data: keep what makes the case, and invent the
  values. The same goes for credentials: a test builds its secrets, keys and tokens at runtime, so that
  nothing in the source looks like one.
- **Never put another app's secret id in `.vault-sync.toml`**, and run `vault-sync push` only when
  asked: it replaces the whole Bitwarden secret with the local `.env`.
- **Migrations are append-only.** Never edit one a database has applied; add
  `migrations/000N_*.sql` and register it in `MIGRATIONS` (`crates/server/src/store.rs`). Finish the
  SQL before you register it: a running `just dev` applies it to the local database seconds later.
  Another branch may have taken your number, and a database that has that number skips yours without
  an error: check `main` when you rebase, and renumber yours if it's taken.
- **No interactive transactions.** The `Sql` trait has reads and atomic batches: read first, then
  write one guarded batch. Inserts use ULIDs made by the server.
- **`AUTH_MODE` defaults to `oidc`.** Local runs need `AUTH_MODE=none` and a loopback `BIND`; the
  server refuses anything else.
- **Mutating `/api` calls need `X-Requested-With: finances-ui`**, the CSRF check. The helpers in
  `crates/ui/src/api.rs` and `scripts/api` send it.
- **The CSP hashes `index.html`'s inline scripts at startup**, so a rebuilt UI needs a server
  restart (`just dev` does it). Nothing loads from another origin.
- **Shared crates (`api`, `crypto`, `sql`) must build for wasm32**: no tokio, no reqwest, no RNG.
- **A new workspace crate the UI uses needs a `COPY` line** in the `ui` stage of
  `deploy/docker/Dockerfile`.
- **A new variable or secret in `infra/compose.yaml` needs an entry in an allowlist in `infra/deploy`.**
  Never make a secret a variable: `infra/stack.env` ends up where other containers can read it. Never
  allowlist the admin credentials (Cloudflare, AWS).
- **The Auth0 application is shared with other apps** and not managed here. Everyone who can
  log in there may use this app, as a user of their own.
- **Users never see each other's data.** Every table with user data has a `user_id`, and every query
  on it filters by the session's user (`Sess`).
- **The database file is encrypted (SQLCipher) with `DATABASE_ENCRYPTION_KEY`**, which must never change or be lost:
  every backup needs it. Plain `sqlite3` can't open the file; `finances copy --plain` makes a readable
  copy, which you delete afterwards. Open the file only through `sqlexec::connect`.
