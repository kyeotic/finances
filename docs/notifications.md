# Notifications

Kyeeper sends a push notification for each new charge, to every device where the user turned them on under
**Notifications** on `/accounts`. How they look and read is in [`design/notifications.md`](design/notifications.md).

| Table | One row is |
|---|---|
| `push_devices` | a device that gets them: its address at Apple and its keys |
| `push_charges` | a purchase to notify about, or that was |
| `push_key` | this server's own key pair |

`crates/server/src/push.rs` writes and sends them, `crates/server/src/store/push.rs` has the queries, and
`crates/ui/src/push.rs` turns them on and off.

## When one comes

`Plaid::sync` sends them at its end, after every bank's transactions and balances. So the number in one is what the
app shows at that moment, from the same functions (`safe_to_spend`, `envelopes`). It's what is left in the charge's
envelope, or safe to spend if it has none or one without a balance. Several charges in one sync have the numbers after
the last of them.

**It comes hours after the purchase.** The bank has to show the charge, then Plaid has to check the bank, one to four
times a day, and then Kyeeper fetches, every hour. A few hours is usual, and a day happens. Only a paid
[hard refresh](plaid.md#fetching-transactions) is quicker.

## What counts as a new charge

Money out that Plaid reports and that joins no transaction Kyeeper has. Not income, refunds,
[internal transfers](transactions.md#internal-transfers) or payments to a card.

- **One purchase notifies once.** A posted transaction that [joins its pending one](transactions.md#recognizing-the-same-transaction)
  isn't new, whatever its amount. Some don't join: a gas pump that holds $125 and then charges $48, when Plaid
  doesn't say that they belong together. If a pending charge that was notified about is gone, the next one in that account
  with the same bank text within 8 days counts as the same purchase (`same_purchase`), and its row in `push_charges` moves
  to that one. A second visit in that time, after a hold that was only dropped, is therefore missed.
- **An account's first transactions are its history**, so they never notify. Neither does a charge from more than
  7 days ago, as after a login that had expired.
- **A transfer whose other side comes later** may first look like a charge.

`take_in` queues a charge in the batch that stores its transaction, so a restart loses none. If Apple can't be reached,
the next syncs try again for a day.

## When safe to spend lags behind the charge

This matters for charges from no envelope: the others don't show it.

- **The bank's balance may leave pending charges in.** Then a purchase from checking lowers it only when it posts, and
  safe to spend is too high until then, unless the user [says so](safe-to-spend.md#balances) on `/accounts`.
- **The balance may be old**, if the bank wants a new login or its balances couldn't be fetched. After 2 days, when the app
  grays the number out, the notification says "(old balance)".
- **A card without an [envelope](envelopes.md#credit-cards)** makes the number too high until its bill is paid: until
  then its purchases are still in checking, and nothing sets them aside.

Purchases on a card that has one are right at once, because they don't depend on a bank's balance.

## How it's sent

These are standard web pushes: encrypted for the device (RFC 8291), so Apple can't read them, and signed with the
server's key (RFC 8292). Neither an Apple developer account nor a secret in `.env` is needed. The server makes the key the
first time and keeps it in the database, which is encrypted. If it's lost, notifications have to be turned on again.

The text is a [declarative message](https://webkit.org/blog/16535/meet-declarative-web-push/), which iOS shows without
running anything from Kyeeper. So there is no service worker, and [updates](design.md#new-versions) work as before. It
needs iOS 18.4, and Kyeeper on the Home Screen. Safari on a Mac can do it too, and other browsers can't.

- The server only sends to `https://*.push.apple.com`. It's in the home network, so an address from a browser mustn't
  lead anywhere else.
- When Apple says that a device is gone (404 or 410), its row is deleted.
- Each subscription records which address opened the app, so tapping the notification returns to
  that installation. Earlier subscriptions use `PUBLIC_URL`. Apple refuses a signature whose contact
  isn't a real address: `BadJwtToken`.
- A server on Plaid's sandbox sends none for charges, because a database from `just prod-sync` has the real devices.
