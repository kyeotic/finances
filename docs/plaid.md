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

Many banks have the user log in on their own site, where Plaid's page sends them and which brings them
back to it. That needs no address registered with Plaid either.

## Logging in again

A login stops working when the bank password changes, or when the bank's consent runs out: after a year
at many banks. Fetching then says that the bank wants the user to log in again. **Log in again** next to
the bank (`POST /api/plaid/items/{id}/link`) opens Plaid's page for the same Item
([update mode](https://plaid.com/docs/link/update-mode/)), and nothing else changes. It also works before
the login expires.

Linking the bank a second time instead makes another Item, which costs one more, and at some banks it
breaks the first one.

## Fetching transactions

**Get new transactions** on `/accounts` calls `POST /api/plaid/sync`, which asks Plaid for what changed
at each bank since the last time (`/transactions/sync`). The first time, the user chooses which account
each of the bank's accounts is, and nothing is stored before that. That choice can't be undone, so take
a `just prod-backup` before linking a bank whose accounts are already here. Nothing fetches on its own
yet.

Plaid needs a minute or so after linking to collect a bank's history, up to 24 months.
[`docs/transactions.md`](transactions.md) says how the transactions are stored. Those of made-up banks
are marked, and don't show in production.

A sync also saves the accounts' [balances](safe-to-spend.md#balances). **Refresh** on the first page is the
same sync.

## Access tokens

An access token reads a bank's data until it's revoked, but only together with our client id and
secret. It never leaves the server or appears in a log or an API response. The database holds it
sealed with `PLAID_TOKEN_KEY` and bound to its Item, inside a file that is
[encrypted as a whole](deployment.md#encryption) with another key.

**Don't lose `PLAID_TOKEN_KEY`.** Without it, every bank has to be linked again. The key is in
Bitwarden, apart from the backups that need it.

## Credentials

All of these are lines in the app's one Bitwarden secret, the admin `.env`:

| Name | From | Used by |
|---|---|---|
| `PLAID_CLIENT_ID` | Plaid dashboard, Developers > Keys: `client_id` | both |
| `PLAID_SANDBOX_SECRET` | the same page: Sandbox secret | `just dev` |
| `PLAID_SECRET` | the same page: Production secret | the deployed app |
| `PLAID_TOKEN_KEY` | `just secrets .env` generates it | both |

`infra/deploy` refuses to build the stack's secrets without `PLAID_CLIENT_ID`, `PLAID_SECRET` and
`PLAID_TOKEN_KEY`.

## Environments

`just dev` runs on Sandbox, and the deployed app on Production (`PLAID_ENV` in `infra/compose.yaml`).

**Sandbox** is free, needs no approval and has made-up banks. Log in with `user_good` / `pass_good`,
at a bank without OAuth such as First Platypus Bank. Its Items expire after 30 days.

**Production** has real banks. Plaid's free
[Trial plan](https://plaid.com/docs/account/billing/#trial-plans) gives a new US or Canadian team 10
Items there, shared by everyone who uses the app. Removing one doesn't free its place, so don't test
with production. A paid plan bills each Item monthly until it's removed. KyFy can't remove one yet, but
the user can at [my.plaid.com](https://my.plaid.com).

It needs a use case chosen and published in Plaid's dashboard, under
[Data Transparency Messaging](https://dashboard.plaid.com/link/data-transparency-v5) for the default Link
customization. Without one, Plaid refuses to open its page (`INVALID_LINK_CUSTOMIZATION`).

Each Item belongs to the user who linked it and to one environment, and the app only uses those of
its own environment. A database copied with `just prod-sync` shows none of production's banks locally.
