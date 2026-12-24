# Plaid

The app links bank logins through [Plaid](https://plaid.com/docs/). Each linked login is a Plaid
*Item* with its own access token, which the server keeps to fetch data later.

## How linking works

1. **Link a bank** on `/accounts` calls `POST /api/plaid/link`. The server creates a Link token and
   returns the URL of Plaid's page ([Hosted Link](https://plaid.com/docs/link/hosted-link/)).
2. The user picks a bank and logs in there. The app never sees the bank password.
3. Plaid's page returns to `/accounts`, which calls `POST /api/plaid/link/finish`. The server asks
   Plaid for the result, exchanges the public token for an access token and stores it.

Hosted Link was chosen over Plaid's script so that the UI still loads nothing from another origin.
Its return address comes from `PUBLIC_URL` and isn't registered with Plaid, so changing the app's
address needs no change there.

Plaid's webhooks can't reach the app through Cloudflare Access, so the server asks Plaid instead. If
the user closes the tab before returning, opening `/accounts` within the hour still picks up the
result.

## Fetching transactions

**Get new transactions** on `/accounts` calls `POST /api/plaid/sync`, which asks Plaid for what changed
at each bank since the last time (`/transactions/sync`). The first time, the user chooses which account
each of the bank's accounts is, and nothing is stored before that. Nothing fetches on its own yet.

Plaid needs a minute or so after linking to collect a bank's history, up to 24 months.
[`docs/transactions.md`](transactions.md) says how the transactions are stored. Those of made-up banks
are marked, and don't show in production.

## Access tokens

An access token reads a bank's data until it's revoked, but only together with our client id and
secret. It never leaves the server or appears in a log or an API response. The database holds it
sealed with `PLAID_TOKEN_KEY` and bound to its Item, so the file, its snapshots and restic's copies
only have ciphertext.

**Don't lose `PLAID_TOKEN_KEY`.** Without it, every bank has to be linked again. The key is in
Bitwarden, apart from the backups that need it.

## Credentials

All of these are lines in the app's one Bitwarden secret, the admin `.env`:

| Name | From | Used by |
|---|---|---|
| `PLAID_CLIENT_ID` | Plaid dashboard, Developers > Keys: `client_id` | both |
| `PLAID_SANDBOX_SECRET` | the same page: Sandbox secret | both, for now |
| `PLAID_SECRET` | the same page: Production secret | nothing yet |
| `PLAID_TOKEN_KEY` | `just secrets .env` generates it | both |

`infra/deploy` refuses to build the stack's env file without `PLAID_CLIENT_ID`,
`PLAID_SANDBOX_SECRET` and `PLAID_TOKEN_KEY`. `PLAID_SECRET` may stay blank until the switch.

## Environments

**Sandbox** is free, needs no approval and has made-up banks. Log in with `user_good` / `pass_good`,
at a bank without OAuth such as First Platypus Bank. Its Items expire after 30 days.

**Production** has real banks. Plaid's free
[Trial plan](https://plaid.com/docs/account/billing/#trial-plans) gives a new US or Canadian team 10
Items there, shared by everyone who uses the app. Removing one doesn't free its place, so don't test
with production.

**The deployed app runs on Sandbox for now.** To switch it to production, once `PLAID_SECRET` is in
`.env`:

1. In `infra/compose.yaml`, set `PLAID_ENV: production`, and `plaid_secret` to
   `{ environment: PLAID_SECRET }`.
2. In `infra/deploy`, replace `PLAID_SANDBOX_SECRET` with `PLAID_SECRET` in the allowlist.
3. `just deploy-env`, then `just redeploy`.

Made-up banks linked before the switch no longer show after it. `just dev` stays on Sandbox.

Each Item belongs to the user who linked it and to one environment, and the app only uses those of
its own environment. A database copied with `just prod-sync` shows none of production's banks locally.
