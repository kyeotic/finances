# Transactions

Kyeeper keeps one row per real transaction, and under it what each source reported about it. Plaid and
Beacon Budget are the sources so far, and both may report the same purchase.

| Table | One row is |
|---|---|
| `accounts` | a real account |
| `account_sources` | an account as one source knows it, and which of ours it is |
| `transactions` | a real transaction, with the user's edits in the `user_*` columns |
| `transaction_reports` | what one source said about a transaction, with everything it sent in `payload` |
| `merchants`, `categories`, `envelopes` | the user's own, whichever source they first came from |
| `aliases` | which of those a source's own name means |
| `merchant_defaults` | the category of a merchant's transactions from a day on |
| `not_duplicates` | look-alikes the user said are two transactions |
| `purchases` | what a store charged at once, and the transaction that paid for it |

Amounts are whole cents, and money out is negative. Plaid's sign is the other way round.

## Days and times

kyeotic asked for the day he used the card, not the day the bank settled it. So a transaction's day is the
earliest that any of its reports gave, also a pending one that has posted since. Beacon exports that day.
Plaid has it for some banks. For others, such as SoFi, a posted transaction only has the day it posted, so
one that Kyeeper never saw pending is dated a few days late.

The day is never converted between time zones. Most transactions have no time of day: Beacon exports
none, and Plaid passes one on for some banks only. `time` holds it in UTC when it belongs to the date we
use. A bank's midnight means it doesn't know, so it's dropped, and the hour a transaction posted isn't
taken for the hour of the purchase.

Chase's times are US Eastern, but Plaid passes them on as UTC, so Kyeeper converts them (`time_of_day` in
`crates/server/src/plaid.rs`). Emails that confirmed orders showed it. Chase sends no time for the hours
before 10:00 Eastern, so a purchase from about 9 PM to 7 AM Pacific has none. Another bank's times need such a
check too.

The page shows a time in the browser's time zone, and only if it falls on the transaction's day there.
Without one, a row shows none.

## Choosing a category

Right-clicking a transaction's category opens every category at once, by folder, and a click saves. On
a touch screen a tap does it. The five that the user chose last come first: `categories.last_set_at` is
when they last chose one, in this picker or under **Edit**. Imports and other edits don't count.

## A merchant's default category

A transaction's category is the first of these that there is (`category!` in `store/ledger.rs`):

1. the one the user chose for it alone, `transactions.user_category_id`
2. its merchant's default on its day, from `merchant_defaults`
3. the sources'

It's worked out on every read, so a new default reaches all of a merchant's transactions, whichever
source reports them and whenever they are imported. It never touches the first kind: those are the
exceptions, and they stay when the default changes.

In the picker, the user can say before the click that it's for the merchant's earlier transactions,
the later ones or all. Earlier and later are counted from the transaction they clicked and include
its day. That transaction loses a choice of its own and follows the default. The picker says how many
others would change, and what they are now. **Back to imported categories** takes the default away.

Choosing a category for one transaction makes it an exception. **Default** as its category under
**Edit** ends that.

A row of `merchant_defaults` holds from its `since` until the merchant's next row, and one without a
category means the sources' again. Earlier transactions alone are therefore two rows: one from the
start, and one from the day after with what held there before.

If an import gives most of a merchant's transactions to another merchant, because it was renamed in
Beacon or we learned what Plaid's name means, the defaults are copied to that one, unless it has its
own (`resolve`). Defaults don't change what Plaid's categories are taken to mean: they say something
about one merchant only. Without a merchant, as with some of Plaid's transactions, there is no default.

## Exempt from analysis

A checkbox, under **Edit** and in the category picker, sets `transactions.exempt`, off by default.
[Reports](#reports) leave these transactions out, and envelopes and the totals on the other pages
still count them. Only the user sets it: Beacon has an "Exclude from Insights", but its export doesn't include
it.

## Internal transfers

Money moved between two of the user's accounts is neither spending nor income, and neither is paying
off a credit card. A transaction is a transfer if `COALESCE(user_transfer, transfer)` (`TRANSFER` in
`store/ledger.rs`). [Reports](#reports) leave transfers out. The list on the home page has them
unless its filter says **No transfers**.

`find_transfers` fills `transfer`, and `transfer_with` with the other side if it finds one. It runs
after every import and at startup, so a change to the rules in `crates/server/src/transfers.rs` reaches
older transactions too. The bank's text and Plaid's category say how likely one is:

| Clue | Examples | A transfer |
|---|---|---|
| sure | a card's bill, "to savings", the user's brokerage | always, even if the other account isn't in Kyeeper |
| possible | "transfer", "payment", "deposit" | with another side that is possible or sure too |
| none | anything else | as the only match of a sure one |
| within | a brokerage's cash going in or out of its money market fund | always, without another side |

The two sides have opposite amounts in different accounts, up to 5 days apart. Of several equal ones,
as many as possible are paired, nearest first. Opposite amounts alone aren't enough, because they are
often a purchase and a refund at another shop. Categories from Beacon aren't used: it files many
purchases under transfers. Payments through Venmo, Cash App or Zelle may go to other people, so the user
marks the ones that don't.

The **Internal transfer** checkbox, under **Edit** and in the category picker, shows what was found and
sets `user_transfer`, which wins and survives imports. It decides about the other side too: one the user
marks counts as sure, and one the user clears is nobody's other side. **Undo my edits** goes back to
what was found.

A transfer whose other account isn't in Kyeeper is one-sided (`transfer_with` is null). The purchases on a
card that isn't in Kyeeper are then in no report, and neither is income that went to such an account first.

## Reports

`GET /api/reports/flow` sums up a period by category, for the diagram on `/reports`. Like any report to
come, it counts only what `counted` in `store/ledger.rs` lets through: nothing exempt, and no internal
transfers. `GET /api/transactions?counted=true` lists the same ones, so a sum and its list always agree.

A category is one sum, which its refunds reduce. If they are more than its purchases, it counts as money
in. Without a category, money in and money out are summed apart. A transaction is in the month of its
day, pending or not.

## Logos

Logos come from Plaid, Beacon and the user. kyeotic decided against a separate logo service, and wants
every logo kept locally. So the database has the images, and none is fetched twice or lost when its source
is gone. The browser loads nothing from other sites: it asks `/api/labels/merchants/{id}/logo`.

- **Plaid** sends the address of a merchant's logo. After each sync the server saves the ones it doesn't
  have, and only from Plaid's two logo hosts. One that failed is tried again when a
  page asks for it.
- **Beacon** has logos in its app but not in its export. `crates/ui/src/beacon-logos.js`, which the user
  copies from `/accounts` and runs in Beacon's web app, saves merchants' names and images from the
  browser's copy of the transactions. `POST /api/import/beacon-logos` takes that file. If Beacon has several
  logos under one name, the one on most of its transactions counts, and none if no logo is on more than half.

Those are in the `logos` table. A logo follows the merchant (through `aliases`), so its transactions from
other sources get it too. If both sources sent one, the latest transaction's counts. A merchant without
one shows its first letter.

**The user's own choice** wins over both, and no import changes it. It's in `merchant_logos`, one for each
merchant, and removing it brings the source's back. A click on a logo offers three ways to choose one:

- **Upload** a PNG, JPEG, GIF, WebP, SVG or ICO file of up to 1 MB. An SVG can hold scripts, but a browser
  never runs them in an `<img>`, and `POLICY` in `logos.rs` forbids them if someone opens the logo's
  address itself.
- **An address**, of an image or a website. For a website, `crates/server/src/web.rs` finds its icons and
  its preview image, and the user picks one. The server is inside the home network, so it only connects
  to public IPv4 addresses, over https, and checks each redirect too. Some sites, such as McDonald's, turn
  away anything that isn't a browser. A `data:` address, which some sites have instead of a link to an
  image, holds the image itself, so nothing is fetched. The field also takes `<svg>` code copied from a
  page, which the browser turns into such an address (`svg_code` in `crates/ui/src/logo.rs`). Colors that
  the page's own styles gave it are lost.
- **Claude** (`claude.rs`), if the server has a key ([`deployment.md`](deployment.md#claude)). It gets the
  merchant's name, searches the web and names up to four pages, which are then looked up like an address
  the user gave. Its answer is never saved without the user picking an image.

## Notes from Amazon

kyeotic asked for notes that say what an Amazon purchase was, without typing them. Amazon's emails come in
through a webhook ([`deployment.md`](deployment.md#webhooks)). Order confirmations and shipments count, and
he asked for deliveries, refunds and everything else to be skipped.

**Every fact has a fallback**, because Amazon changes its emails now and then.
`crates/server/src/amazon.rs` reads the subject, the text and the HTML:

| Fact | From |
|---|---|
| it's an order | a subject that starts with "Ordered"; or else "thanks for your order" in the text or HTML, if it's from `auto-confirm@amazon.com` |
| it's a shipment | a subject that starts with "Shipped"; or else "your package was shipped" in the text or HTML, if it's from `shipment-tracking@amazon.com` |
| the items | the subject; or else lines such as "1 item: Office" or "1 Office item" in the text or HTML |
| the order number and total | the text; or else the HTML |

The log says for each email which parts had the items and the total, so a part that has stopped working can
be noticed while the others still do. If none has them, the email is listed as failed under its webhook.

**The items are categories.** Since July 2026 Amazon's emails don't name products. The subject says
"Ordered 3 items: Office, Pantry, and more", and the note is that text without its first word, or only
"Office" for a single item. Amazon has no setting that brings the names back. The note doesn't choose a
category in Kyeeper: kyeotic does that himself.

**An email is a row of `purchases`**, which waits until its transaction is there. After every email and
every import, `match_purchases` in `store/purchases.rs` looks for transactions of exactly that amount at
Amazon, from 2 days before the order to 5 days after the latest email about it. The nearest day wins. If
two are equally near, neither gets a note, because it could be the wrong one.

Amazon charges each shipment by itself. A "Shipped" email with the order's total is the same purchase, and
moves the end of the wait. One with another total is a purchase of its own, and the whole order's row then
finds nothing.

**Two charges can add up to one purchase**, for example an order and its driver's tip, which Amazon charges
by itself and doesn't mention in the email. If no single charge has the purchase's amount, two at Amazon in
the same days and on the same account share its note, but only if nothing else is possible: no other two add
up to it, and neither fits another purchase. It's a guess that every import checks again, so a charge of the
whole amount replaces it. In a year of kyeotic's charges, about 1 in 100 orders would have found two wrong
ones if its own charge had been missing. Three would be wrong much more often, so Kyeeper doesn't try.

**The note is shown only if there is no other.** The user's wins, also an empty one, and then a source's
(`NOTE` in `store/ledger.rs`). It's worked out on every read and never copied, so **Undo my edits** brings
it back.

What gets no note: refunds, an order charged in three or more parts without an email about each shipment, one
partly paid with a gift card if the email's total doesn't say so, and
purchases from before the webhook was set up, unless Pigeon sends their emails again.

The table isn't only for Amazon. Another store needs its own reader, and a condition in `AT_STORE` that
recognizes its transactions.

## Sources never overwrite the user

`take_in` in `crates/server/src/store/ledger.rs` stores what a source delivers. Then it works out each
transaction again from its reports: Plaid decides the amount and whether it's pending, and Beacon
decides the description, note, merchant, category and envelope, which it calls a bucket. The
[earliest date](#days-and-times) counts, whoever gave it. An edit in Kyeeper is stored apart from both and
wins, and so does a category's envelope ([`envelopes.md`](envelopes.md#a-transactions-envelope)).

A source's name for a merchant, category or envelope is looked up in `aliases`. Renaming one in Kyeeper
changes only our name, so the next import still finds it.

Plaid has its own merchants and categories, and no envelopes. From the transactions that Beacon reported
too, Kyeeper learns which merchant and category Plaid's names mean, if more than half agree. Until then
the Plaid merchant keeps its own name and the page shows Plaid's category.

## Recognizing the same transaction

The user says once which account each account of a source is. Nothing is imported for it before that.
Then, for each report:

1. An id the source has sent before updates that report.
2. A posted transaction that Plaid says replaces a pending one joins it, so the edits stay. Plaid can't
   always say. Then it joins one that Plaid withdrew, with the same bank text, dated within 8 days, as a
   long weekend can hold a charge up. The amount may have grown by up to half, as with a restaurant's
   tip, if each is the other's only candidate. Plaid may have withdrawn it in an earlier fetch, unless
   it's a deposit whose [funding](envelopes.md) another one has taken over: then this is the next deposit.
3. Otherwise it joins a transaction of the same account and amount, dated within 5 days, that this
   source hasn't reported (`crates/server/src/matching.rs`). The one with the same bank text wins,
   nearest date first. Plaid has two versions of that text, the bank's and its own (`name`), and either
   counts. If the text differs, each must be the other's only candidate.
4. What's left becomes a new transaction. If it looks like another, the home page asks the user.

One source's own rows are never merged with each other: two equal bus fares are two purchases. Linking
a bank again counts as another source, because Plaid gives everything new ids. A wrong match can be
taken apart under **Edit**.

## Importing from Beacon Budget

`/accounts` takes Beacon's CSV export (Settings, Export transactions). A newer export can be imported
over an older one: it adds the new rows and updates those whose note, category, bucket or description
changed. A row that is no longer in the export stays.

An export always has every account. Once Plaid has reported an account's transactions, a newer export no
longer changes that account, and the page says which ones were left out. Otherwise the export would bring in
again what Plaid has, and any copy that isn't [recognized](#recognizing-the-same-transaction) would be a
duplicate. The user edits those transactions here, not in Beacon. The first export of an account always
counts, because it has the years before Plaid's.

The export has no ids, so a row's id is a hash of its account, date, amount and bank text, and a count
for equal rows. Pending rows are left out. A file with split transactions is refused.

## Adding a source

Write a reader that makes a `Delivery` (`crates/server/src/beacon.rs` is one) and call `take_in`. It
needs each transaction's account, date, amount and bank text, and an id that stays the same.
