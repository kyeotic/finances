# Transactions

KyFy keeps one row per real transaction, and under it what each source reported about it. Plaid and
Beacon Budget are the sources so far, and both may report the same purchase.

| Table | One row is |
|---|---|
| `accounts` | a real account |
| `account_sources` | an account as one source knows it, and which of ours it is |
| `transactions` | a real transaction, with the user's edits in the `user_*` columns |
| `transaction_reports` | what one source said about a transaction, with everything it sent in `payload` |
| `merchants`, `categories`, `buckets` | the user's own, whichever source they first came from |
| `aliases` | which of those a source's own name means |
| `not_duplicates` | look-alikes the user said are two transactions |

Amounts are whole cents, and money out is negative. Plaid's sign is the other way round. The date is
when a transaction was authorized, or when it posted if the source doesn't say; Beacon exports the
same.

## Sources never overwrite the user

`take_in` in `crates/server/src/store/ledger.rs` stores what a source delivers. Then it works out each
transaction again from its reports: Plaid decides the date, amount and whether it's pending, and
Beacon decides the description, note, merchant, category and bucket. An edit in KyFy is stored
apart from both and wins.

A source's name for a merchant, category or bucket is looked up in `aliases`. Renaming one in KyFy
changes only our name, so the next import still finds it.

Plaid has its own merchants and categories, and no buckets. From the transactions that Beacon reported
too, KyFy learns which merchant and category Plaid's names mean, if more than half agree. Until then
the Plaid merchant keeps its own name and the page shows Plaid's category.

## Recognizing the same transaction

The user says once which account each account of a source is. Nothing is imported for it before that.
Then, for each report:

1. An id the source has sent before updates that report.
2. A posted transaction that Plaid says replaces a pending one joins it, so the edits stay.
3. Otherwise it joins a transaction of the same account and amount, dated within 5 days, that this
   source hasn't reported (`crates/server/src/matching.rs`). The one with the same bank text wins,
   nearest date first. If the text differs, each must be the other's only candidate.
4. What's left becomes a new transaction. If it looks like another, `/transactions` asks the user.

One source's own rows are never merged with each other: two equal bus fares are two purchases. Linking
a bank again counts as another source, because Plaid gives everything new ids. A wrong match can be
taken apart under **Edit**.

## Importing from Beacon Budget

`/accounts` takes Beacon's CSV export (Settings, Export transactions). A newer export can be imported
over an older one: it adds the new rows and updates those whose note, category, bucket or description
changed. A row that is no longer in the export stays.

The export has no ids, so a row's id is a hash of its account, date, amount and bank text, and a count
for equal rows. Pending rows are left out. A file with split transactions is refused.

## Adding a source

Write a reader that makes a `Delivery` (`crates/server/src/beacon.rs` is one) and call `take_in`. It
needs each transaction's account, date, amount and bank text, and an id that stays the same.
