# Design: the transaction list and edit form

Part of Kyeeper's [design](../design.md). How the data works is in
[`docs/transactions.md`](../transactions.md).

kyeotic asked for the list in a [report](reports.md) to be the same one, so that editing works
identically. Both are `Ledger` in `crates/ui/src/ledger.rs`: what changes there changes in both.

## The home page

kyeotic asked for the list to be on the home page, under [safe to spend](safe-to-spend.md), and not have a tab.
He had the number of transactions, "Money in" and "Money out" removed there, and the drop-downs for account,
category, envelope and transfers put behind a toggle. He didn't like the word "Filters"
on it, so it's a funnel.

- Search stays in sight, and so does the merchant that a click on a name chose, as neither is a drop-down.
- The filters open by themselves when one is chosen, because links on other pages and in the list do that. Closed,
  the funnel is outlined and has the number of those that are on, so that a short list explains itself. An envelope
  doesn't count, as it has [a panel](envelopes.md#one-envelope) above the list.
- Old addresses under `/transactions` lead to `/` with their filters.

### Pulling down to refresh

kyeotic asked for a pull-down on the home page, because an app on an iPhone's home screen has no other way to show
what he changed on another device. In a thread about new versions, he turned down polling in the background, so
nothing loads by itself.

- It loads what Kyeeper already has: the list, safe to spend, the envelope's panel, the filters' choices and the possible
  duplicates. It never asks Plaid for a [paid refresh](safe-to-spend.md).
- A disc with an arrow comes down beside the name on top. It turns marigold once letting go will load, and spins until
  everything is there. Until then the page stays as it was, and so do its filters, search and open panels afterwards.
- It's all or nothing. If anything fails, the page keeps what it had and says that it may be out of date.
- Only one finger that goes down on a page that's already at its top pulls, so that scrolling up fast doesn't.
- It only watches the finger. The browser still scrolls, taps and bounces as always.
- While a form or a picker is open, a pull does nothing, as the new list would close it. If one is opened, or something is
  saved, before the data is there, the page says so and keeps the old data.

## Grouped by day

kyeotic asked for a header for each day, with only the time on the transactions under it: local time
zone, 12-hour clock, no seconds.

- The header stays at the top while its day scrolls by. It says "Today" or "Yesterday" too, and has the
  year only if it isn't this one.
- The day is the bank's date and is never converted, because a conversion could move a transaction to
  another day.
- Most transactions have no time: Beacon exports none, and Plaid has one for some banks only. Those rows
  show no time, and no placeholder.

## Name and note

kyeotic asked for the description column to be called Name, and for a Note column with his own text.

- A click on the note edits it in place. Enter or leaving the field saves, and Escape cancels.
- With a mouse, "Add note" appears only on the row under the pointer, so that empty notes don't fill the
  column. On a phone, a first note is added in the edit form.
- An Amazon purchase without a note shows what its email said was bought. It looks like any other note,
  and is edited the same way.

## The envelope picker

kyeotic asked for a right-click on a transaction's envelope to change it, as it does for a
[category](categories.md#the-category-picker). It works the same way: one click saves and closes it, a left
click still filters the list, and a tap opens it on a touch screen.

Chosen while building it:

- The envelopes are under their groups, in the order of the Budget page. They have no colors, as a group's
  color is only a stripe there.
- Archived envelopes are left out, unless the transaction is in one.
- It changes only this transaction. Which envelope a category or merchant goes to is set on the Budget page,
  and "Default" in the edit form goes back to that.
- It has no recent ones on top: the envelopes are few enough to see at once.
- A transaction in no envelope says "Add envelope" under the pointer. A phone leaves that out, as for notes,
  because many have none: they come out of [safe to spend](safe-to-spend.md).

## Logos

kyeotic asked for the merchant's logo on the row if there is one. Without one, the row shows the name's
first letter on a pale tint, so that rows line up either way. The same name always gets the same tint.

He wants to fill in the missing ones himself: a click on a missing logo offers an upload, an address or
an LLM that finds one. A click on any logo does it, there and on the Merchants page, so that a wrong one can
be replaced too.

- An upload saves at once. What comes from an address or from Claude is a guess, so its images are shown
  first, and a click on one saves it.
- The new logo appears on all of the merchant's rows without loading the list again.
- "Ask Claude to find it" says what Claude gets, because merchants' names are private. Without a key, it
  isn't there.

## What a row leaves out

kyeotic asked for "Edited" to go from the list, and was fine with it in the edit form. There, each field
that he changed says "Edited" next to its name.

Under the name, a row shows only its time, "Pending", what kind of transfer it is, and "Exempt". The
last two weren't requested. They are there because they change what reports count.

## On a phone

A transaction's card has its name and amount first, then the note, then category, envelope and account.
Empty fields are left out.

## The edit form

The pencil on a row opens a form under it, for the fields that change less often. kyeotic asked for
"Exempt from analysis" as a single on or off setting, off by default, for later reports. He confirmed
that it means the same as Beacon's "Exclude from Insights", which Beacon doesn't export.

If the row saves something while its form is open, the form starts over with the new values. Otherwise,
saving the form would put the old ones back. Text typed but not saved is lost then.
