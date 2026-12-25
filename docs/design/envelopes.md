# Design: envelopes

Part of KyFy's [design](../design.md). How they work is in [`docs/envelopes.md`](../envelopes.md).

kyeotic asked for Beacon's buckets to be called envelopes and to be more than read-only: he wants to edit
them, assign categories to them and set funding rules. They still match Beacon's buckets.

## Funding

What he doesn't like about Beacon is that it funds on set days, whether the paycheck came or not. He asked for:

- a funding schedule as an object of its own, with an expected frequency such as once a month, twice a
  month or every two weeks
- a paycheck associated with it, whose arrival triggers the funding, early or late

On the first version, he asked for two changes:

- It's called income and not a paycheck, because there can be several sources.
- What it does is explained in the form that adds one, and not on the page all the time.

Chosen while building it:

- A schedule is at the top of the page, because nothing is funded without one.
- One chooses the income by who pays it, and it gets that name until one gives it another. Below that, the
  payer's latest deposits say which of them would have filled the envelopes. A payer may make small deposits
  too, so a smallest amount is filled in: half of the payer's usual deposit.
- "Next expected around" is all that the page says about the calendar, because nothing happens on that day.
- Each income says what its next deposit adds. There is no sum of these, as they come on different days.
- There are two kinds of rules, a fixed amount and ready by a date. Beacon's third, Flexible Catch-Up, is
  left out. He was asked whether he uses it, and didn't say.

## Groups

kyeotic asked for groups, such as Utilities for electric, gas, garbage and water, that look like the days in the
[transaction list](transactions.md#grouped-by-day). They use the same heading.

Chosen while building it:

- One types a group's name in the envelope's form, which suggests the ones there are. There is no page for groups.
- Groups are in alphabetical order. Envelopes without one are last, under "No group". Without any group,
  there are no headings.
- Envelopes with and without a balance are in one list. They were two at first, which would have torn groups
  apart. What a missing balance means is explained in the form.

## Balances

- An overspent envelope is below zero and red, as he confirmed. Other balances are in ink, not green:
  green is for money that comes in.
- He settled that KyFy's rule wins over Beacon's bucket, and that Free-to-Spend waits until there are bank
  balances. So the page can't say yet when envelopes promise more than there is.
- Beacon's envelopes say "Not set" until he gives them a balance. Bringing balances and rules over from
  Beacon is to be a second feature.
- One Save button covers everything about an envelope. Moving money is apart from it, as it changes two.
- An archived envelope is folded away at the bottom of the page, and isn't offered for transactions.
