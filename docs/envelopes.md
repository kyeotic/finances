# Envelopes

An envelope holds money for something. Income fills it, by a rule, and transactions empty it. Beacon
Budget calls them buckets, and an import matches its buckets to them. No money moves at a bank.

| Table | One row is |
|---|---|
| `envelopes` | an envelope, with the rule that funds it |
| `funding_schedules` | an income: who pays, and how often to expect it |
| `fundings` | one time that a schedule funded its envelopes, and the deposit that triggered it |
| `funding_deposits` | a deposit that a schedule has seen, with the day it had then |
| `envelope_entries` | what went in or out besides transactions: a funding, a move, the starting balance, a correction |
| `category_envelopes` | the envelope of a category's transactions from a day on |

`crates/server/src/store/envelopes.rs` reads and writes them, and `crates/server/src/funding.rs` works
out amounts.

## A transaction's envelope

It's the first of these that there is (`envelope!` in `store/ledger.rs`), worked out on every read:

1. the one the user chose for it alone, `transactions.user_envelope_id`
2. its category's on its day, from `category_envelopes`, unless it's an
   [internal transfer](transactions.md#internal-transfers)
3. Beacon's bucket

A category has no say in transfers because purchases on a card count on the day they were made, so paying
the card's bill would count them twice.

A category has one envelope at most, and a change holds from the day it's made. Beacon's Free-to-Spend is
the money that is in no envelope. It's a row in `envelopes`, so that a transaction can be put there, but it
has no balance and isn't on `/envelopes`.

## Groups

A group is only a name on its envelopes, `envelopes.group_name`, like a category's folder: it exists as long
as an envelope has it. Upper and lower case don't matter, and a second envelope gets the spelling of the
first. Beacon has groups too, but its export doesn't include them.

## The balance

It's the sum of an envelope's entries and its transactions since `envelopes.since`, the day the user gave
it a balance. The balance is as of the end of that day. Beacon's export has no balances, so its envelopes
have none until then, and aren't funded. A balance can go below zero.

Transactions that are exempt from analysis count, because the money is gone. Those of Plaid's made-up
banks never do.

## A deposit triggers the funding

Not the calendar: income may come early or late, and kyeotic wants the envelopes funded when it does.
There can be several incomes, and each envelope is funded by one of them. `fund` runs after everything that can bring or change a deposit. One funds the envelopes if

- it's from the schedule's payer, a merchant, and of `min_cents` or more,
- it's from the day the payer was chosen or later, and isn't an internal transfer,
- and the schedule hasn't funded within a few days of it (`Frequency::min_days_apart`), so that a bonus or
  the other half of a split deposit doesn't fund again.

A deposit is judged by the day it had when KyFy first saw it (`funding_deposits`). Its date can still move
[to an earlier one](transactions.md#days-and-times), and one that was too close to another funding would
otherwise fund after all.

A pending deposit may be gone when it settles, and come back as another transaction. A new deposit within
8 days of the one that's gone takes its funding over and adds nothing. That's apart from
`min_days_apart`, which can't be 8 days for weekly income: the next deposit comes after 7.

The funding has that day as its date. It's stored, so that a new rule never changes an old one. If an import
gives the payer's transactions to another merchant, the schedule follows, like a merchant's defaults.

The user can also fund without a deposit, and one that comes a few days later then doesn't. A funding
that is undone keeps its row, so that its deposit doesn't fund again, nor another of the same day.

A deposit funds as soon as KyFy has it. Nothing fetches transactions on its own yet
([`plaid.md`](plaid.md#fetching-transactions)), so that is when the user imports or syncs.

## What a funding adds

- **A fixed amount** is the same each time, up to a balance to stop at if there is one.
- **Ready by a date** divides what's missing by the deposits still to count on, this one included. Their
  number comes from the schedule's frequency. One expected within 3 days of the date isn't counted on, as
  it may be late.

A date can repeat. If at least half of the amount was spent in the 10 days before it, the bill was
paid early, and the funding saves for the next one.

The balance that counts is the one on the deposit's day, so an import that brings two deposits funds for
each as if they had come one by one.
