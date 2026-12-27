# Envelopes

An envelope holds money for something. Income fills it, by a rule, and transactions empty it. Beacon
Budget calls them buckets, and an import matches its buckets to them. No money moves at a bank.

| Table | One row is |
|---|---|
| `envelopes` | an envelope, with its target and the rule that funds it |
| `envelope_groups` | a [group](#groups) of envelopes |
| `funding_schedules` | an income: who pays, and how often to expect it |
| `fundings` | one time that a schedule funded its envelopes, and the deposit that triggered it |
| `funding_deposits` | a deposit that a schedule has seen, with the day it had then |
| `envelope_entries` | what went in or out besides transactions: a funding, a move, the starting balance, a correction |
| `category_envelopes` | the envelope of a category's transactions from a day on |
| `merchant_envelopes` | the same for a merchant's |
| `card_envelopes` | the envelope that holds the money for a credit card's bill, from the end of a day on |

`crates/server/src/store/envelopes.rs` reads and writes them, and `crates/server/src/funding.rs` works
out amounts.

## A transaction's envelope

It's the first of these that there is (`envelope!` in `store/ledger.rs`), worked out on every read:

1. the one the user chose for it alone, `transactions.user_envelope_id`
2. its merchant's on its day, from `merchant_envelopes`, unless it's an
   [internal transfer](transactions.md#internal-transfers)
3. its category's, from `category_envelopes`, with the same exception
4. the card's, if it's a [payment to a credit card](#credit-cards)
5. Beacon's bucket

Merchants and categories have no say in transfers because purchases on a card count on the day they were
made, so paying the card's bill would count them twice.

The user chooses the first with a right-click on the transaction's envelope, or under **Edit**, where **Default**
ends it.

An envelope can have several categories and merchants. Each of those has one envelope at most, and a change
holds from the day it's made. Beacon's Free-to-Spend is the money that is in no envelope, which Kyeeper calls
[safe to spend](safe-to-spend.md). It's a row in `envelopes`, so that a transaction can be put there, but it
has no balance and isn't on `/budget`.

## Groups

A group is a row in `envelope_groups`, with or without envelopes, and `envelopes.group_name` is the name of one. Upper
and lower case don't matter, and an envelope gets the spelling of the group. A name that no group has makes one. An
emoji before the name doesn't change the group's place in the list. The color comes from Beacon. Only a group without
envelopes, archived ones included, can be removed.

`PUT /api/envelopes/names` renames groups and envelopes, all of them or none. An import of Beacon's buckets finds an
envelope that was renamed, but gives it the name of Beacon's group again.

## The balance

It's the sum of an envelope's entries and its transactions since `envelopes.since`, the day the user gave
it a balance. The balance is as of the end of that day. Beacon's CSV export has no balances, so its envelopes
have none until then, and aren't funded. [The import of its buckets](#beacons-buckets) gives them one. A balance can go below zero.

Transactions that are exempt from analysis count, because the money is gone. Those of Plaid's made-up
banks never do.

## Credit cards

A credit card can have an envelope that holds the money for its bill, chosen on `/accounts` and stored in
`card_envelopes`. Without one, a purchase on the card empties its own envelope while the money is still in
checking, and [safe to spend](safe-to-spend.md) goes up. Two rules, worked out on every read:

1. **Everything on the card changes the card's envelope** by the same amount, except payments to the card
   (`held` in `store/envelopes.rs`). Purchases, fees and interest add to it, and refunds take from it. A
   purchase still comes out of its own envelope too.
2. **A payment comes out of the card's envelope on the paying side**, which is the
   [other side of the transfer](transactions.md#internal-transfers) (`envelope!`). Checking and the envelope go
   down together, so nothing has to wait for the withdrawal, as it does in Beacon.

With made-up amounts: $1,000 in checking, $200 in Groceries and nothing owed, so $800 is safe to spend. $50 of
groceries on the card make it $150 in Groceries and $50 in the card's envelope, and still $800. A purchase of
$30 in no envelope makes it $770. Paying the $80 changes nothing more: $920 − 150 − 0 = $770.

- **It starts with everything the card owes**, which the user types in as the envelope's balance, with pending
  charges and with a payment that hasn't left checking yet. With less, paying off the rest would take the
  envelope below zero, and purchases would make safe to spend go up again until it's back.
- **It counts from the day after it was chosen**, not from the envelope's first day: the balance may have been
  corrected since. A card that gets another envelope leaves what it charged before in the old one.
- **The envelope's list of transactions** has the card's that rule 1 counts, by the same `CARD_ENVELOPE`, and the
  payments of rule 2. `cards=none` leaves the card's out.
- **A card's balance at the bank isn't used.** It changes on other days than checking does.
- **If checking shows a payment before the card does**, the envelope holds too much until the card has it.
- **A payment from an account that isn't in Kyeeper** never comes out. The user corrects the balance.
- **Importing Beacon's buckets again** sets the envelope back to what Beacon has in it.

## A deposit triggers the funding

Not the calendar: income may come early or late, and kyeotic wants the envelopes funded when it does.
There can be several incomes, and each envelope is funded by one of them. `fund` runs after everything that can bring or change a deposit. One funds the envelopes if

- it's from the schedule's payer, a merchant, and of `min_cents` or more,
- it's from the day the payer was chosen or later, and isn't an internal transfer,
- and the schedule hasn't funded within a few days of it (`Frequency::min_days_apart`), so that a bonus or
  the other half of a split deposit doesn't fund again.

A deposit is judged by the day it had when Kyeeper first saw it (`funding_deposits`). Its date can still move
[to an earlier one](transactions.md#days-and-times), and one that was too close to another funding would
otherwise fund after all.

A pending deposit may be gone when it settles, and come back as another transaction. A new deposit within
8 days of the one that's gone takes its funding over and adds nothing. That's apart from
`min_days_apart`, which can't be 8 days for weekly income: the next deposit comes after 7.

The funding has that day as its date. It's stored, so that a new rule never changes an old one. If an import
gives the payer's transactions to another merchant, the schedule follows, like a merchant's defaults.

The user can also fund without a deposit, and one that comes a few days later then doesn't. A funding
that is undone keeps its row, so that its deposit doesn't fund again, nor another of the same day.

A deposit funds as soon as Kyeeper has it. That's within minutes of Plaid seeing it
([`plaid.md`](plaid.md#fetching-transactions)).

## The target

What the envelope should hold, with or without a day it's needed by. The day can come again every so many
weeks or months. The list shows how much of it is there. An envelope without funding can have one too.

## What a funding adds

- **A fixed amount** (`fixed`) is the target spread evenly over the deposits between two of its days
  (`Target::each_time`), as if the envelope were empty every time. For $400 a month and two deposits a month that's
  $200, whatever the envelope holds and whenever the bill is paid. The user doesn't type it, so it follows the target
  and the schedule. The target has to come again.
- **Reach the target** (`ready_by`) divides what's missing by the deposits still to count on, this one
  included. Their number comes from the schedule's frequency. One expected within 3 days of the target's day
  isn't counted on, as it may be late. Nothing is added once the target is there.
- **Flexible catch-up** (`catch_up`) adds that fixed amount, or what reaching the target adds if that's more,
  because spending or a missed deposit put the envelope behind. It goes on past the target, so that what isn't spent
  stays. The target has to come again.
- **A total target** (`total`) is like reaching the target, but what was spent since the start of
  `envelopes.total_from` counts as saved. With $10,000 for a vacation and $5,000 put in halfway, $3,000 of flights
  leave a balance of $2,000, and the deposits still to come add $5,000 and not $8,000. A refund changes nothing
  either, but a move and a corrected balance do. The target can't come again. What the envelope held on
  `total_from` counts too. That day can be before the envelope had a balance: what was spent between the two counts as
  saved, and the balance stays as it is.

A fixed amount and flexible catch-up can stop at a balance. The first three are Beacon's Fixed Contributions, Reach
Target Balance and [Flexible Catch-Up](https://beaconbudget.com/help/funding-schedules-and-expenses).

Only the rule decides how a bill counts. Kyeeper doesn't guess whether one was paid early: if it was, reaching the target
and flexible catch-up fill the envelope again by the same day, and a fixed amount stays the same.

The balance that counts is the one on the deposit's day, so an import that brings two deposits funds for
each as if they had come one by one.

### What the next one will add

`GET /api/envelopes` works out each envelope's next funding with the same code as a funding (`Held::share` in
`store/envelopes.rs`), and why it's nothing (`Nothing`). It changes nothing. The amounts are for a day, because the
number of deposits before a target's day depends on it: the day asked for with `on`, else the one the deposit is
expected on. That goes by the schedule's last funding or, before the first, by the payer's last deposit. A day too
close to another funding adds nothing, as a deposit wouldn't then.

The page of an income also shows what would be [safe to spend](safe-to-spend.md) afterwards: what is now, plus a
deposit as large as expected (`next_deposit`), less what envelopes then hold more. What an overspent envelope lacks
doesn't count, as it's off already.

The next deposit is expected to be the average of the payer's last three of `min_cents` or more, without unusual ones.
Those are further from the average of the last ten than 1.2 times their standard deviation, above or below. An earlier
deposit takes the place of an unusual one. When the pay changes for good and hardly varied before, the first three
deposits of the new amount count as unusual, and the fourth doesn't.

The balances are today's, so what is spent or moved before the deposit comes changes the amounts.

## Beacon's buckets

Beacon's CSV export has no balances, targets or rules, but its web app keeps them in the browser.
`crates/ui/src/beacon-buckets.js`, which the user copies from `/budget` and runs there, saves them to a file.
`POST /api/import/beacon-buckets/plan` works out from it what the import would do and changes nothing. The user
corrects which envelope each bucket fills, and `POST /api/import/beacon-buckets` does it, all or nothing.
`crates/server/src/buckets.rs` reads the file.

- **An envelope** is found by what Beacon calls it, then by its name, then by its name without emoji and
  punctuation. The bucket's name is stored as an alias, so that Beacon's transactions find it from then on.
- **The balance** is as of the end of the day the file was saved. Merchants and categories come here from the
  next day on, because that balance already has what was spent before.
- **All buckets** are funded by the one income the user has or chooses, whatever Beacon's schedule was.
- **Days** in the file are times in UTC that Beacon shows in the user's time zone, so the import needs it.
- **A vault** is archived and gets no balance, target or funding: its money is in savings.
- **What an envelope has** and its bucket doesn't is kept. Importing again corrects the balances.

Partial spending isn't brought over, because an overspent envelope goes below zero here. Neither are notes.
