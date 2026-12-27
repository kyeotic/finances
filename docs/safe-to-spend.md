# Safe to spend

The number on top of the home page, and in a small card on `/budget`, is what's in checking, less what's in
envelopes. `safe_to_spend` in `crates/server/src/store/spending.rs` works it out on every read, and nothing
stores it.

With made-up amounts: $2,400 in checking, and envelopes of $700, $250, $200 and one that is $20 overspent.
2,400 − 700 − 250 − 200 − 0 = $1,250.

- **Accounts** count if they are checking. An account is what the user chose on `/accounts`
  (`accounts.user_kind`), else what the bank says (`account_sources.kind`), else checking. A credit card is
  always one, and never counts.
- **Envelopes** count unless they are archived or have no balance yet. An overspent one counts as zero: what
  it lacks has left the account already, and a negative amount would add it back.
- **What's owed on cards isn't subtracted.** [The cards' envelopes](envelopes.md#credit-cards) hold that money.
  Purchases on a card that has none make the number too high until it's paid.
- **Bills aren't subtracted before their envelope is funded**, because income is expected to fill it.

## Balances

Each sync also saves what Plaid has for the bank's accounts, after its transactions
(`Plaid::sync_balances`). If that fails, the transactions stay. Two calls bring them, and both are free:

- `/item/get` says when Plaid last heard from the bank, `plaid_items.last_successful_update`, and whether the
  bank wants a new login. The time of the sync isn't the balance's age. Plaid hears from a bank about once a
  day, so syncing more often doesn't make it newer.
- `/accounts/get` has the balances. `/accounts/balance/get` would ask the bank itself, but each call costs
  money. So does a [hard refresh](plaid.md#fetching-transactions), which renews these too.

`available` counts, or `current` if the bank gives no other. The balances of cards, loans and investments
aren't kept.

`available` normally has pending charges taken out, as the envelopes do. If a bank leaves them in, the user clears
**Bank takes pending charges out** at that account on `/accounts` (`accounts.pending_taken_out`), and
`safe_to_spend` takes them out: all money that leaves the account and is pending, also transfers and payments to
cards. Pending deposits aren't added.
