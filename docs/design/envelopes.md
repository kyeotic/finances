# Design: the budget

Part of Kyeeper's [design](../design.md). How they work is in [`docs/envelopes.md`](../envelopes.md).

kyeotic asked for Beacon's buckets to be called envelopes and to be more than read-only: he wants to edit
them, assign categories to them and set funding rules. They still match Beacon's buckets.

## The page

kyeotic asked for the page to be called Budget. It was Envelopes at first. Income is at the top, each in a compact
row with three amounts: what the next deposit is expected to be, what the envelopes take from it, and what's left
over, which is green, or red below zero. He wants them smaller than what's safe to spend, and the rest of the
income's own page only there. Income and envelopes have a header each, because income isn't an envelope: when the
page's title was "Envelopes", income under it was misleading, and it moved to the bottom for a day.

He asked for safe to spend here too: "when adjusting budgets, it's important to see the safe to spend change". It's a
small card between the title and the income, and not the panel of the [home page](safe-to-spend.md).

He had asked for the money in all envelopes right under the title, without a label, and for a button to edit and one
to add on the far right. They are at the header of the envelopes now, as they say nothing about income. The second
button is a plus without a word. It opens a dialog with two tabs, for an envelope and for a group. An envelope's
group is a drop-down that can be cleared. At first a new group was the last choice in that drop-down, which he
didn't like.

Chosen while building it:

- The address is `/budget`. The old one, `/envelopes`, leads there, also to an income's page.
- The card with safe to spend stays at the top of the screen as the page scrolls, because the envelope one edits may be
  far down. It has the number alone, red or gray as on the home page, which says why.
- Income has a plus as well. Without any income, a button with words takes its place.
- Under an income's name is only the day its next deposit is expected.
- What was typed as the name stays when one changes tabs, and the dialog keeps its height, so that the tabs stay
  under the pointer.
- The dialog asks only for the name and the group. Then the new envelope's form opens and scrolls into view, for
  its balance, target and funding: the group may be far down, and nothing would seem to have happened.
- A new group scrolls into view too. A group that is folded opens for a new envelope.
- A name that is taken is refused, and the dialog says if the other one is archived.

## Funding

What he doesn't like about Beacon is that it funds on set days, whether the paycheck came or not. He asked for:

- a funding schedule as an object of its own, with an expected frequency such as once a month, twice a
  month or every two weeks
- a paycheck associated with it, whose arrival triggers the funding, early or late

On the first version, he asked for two changes:

- It's called income and not a paycheck, because there can be several sources.
- What it does is explained in the form that adds one, and not on the page all the time.

Chosen while building it:

- Without any income, an envelope's form and the import say where to add it.
- One chooses the income by who pays it, and it gets that name until one gives it another. Below that, the
  payer's latest deposits say which of them would have filled the envelopes. A payer may make small deposits
  too, so a smallest amount is filled in: half of the payer's usual deposit.
- "Expected around" is all that the page says about the calendar, because nothing happens on that day.
- Each income says what its next deposit adds. There is no sum of these, as they come on different days.
- The first three kinds of rules are Beacon's. He uses them all, and in the form "Flexible catch-up" keeps its name because he
  knows it. The form says in a sentence what the chosen one does.

He asked for shorter names in the table's Funding column: Target, Catch up, Total and Fixed. What the next deposit adds
is below the last three, and not below Target.

Chosen while building it: the page of an income, an envelope's panel and the import use the same short names. The panel
and the income's page say what's next for Target too.

At first a fixed amount was a number one typed, and Kyeeper took a bill for paid if half of it was spent in the 10 days before
its day. He asked for neither: "The way bills are counted or funded should depend only on the contribution type."

- **A fixed amount** is worked out as if the envelope were empty every time. His mortgage has it, so paying early
  changes nothing. The form says how much it is while one types the target.
- **Flexible catch-up** adds more when the envelope is behind, and that's the point of it.
- **Reach the target** is for bills that vary, such as water and electricity. After a low one there is less to save, and
  he wants that.

He asked later for a total target. When he saves for a vacation and books the flight and the hotel before it, that
"shouldn't change the total amount" he contributes, nor what each deposit adds.

Chosen while building it:

- It's a fourth kind of funding and not a switch on "Reach the target".
- Under the balance, the envelope says how much was saved of the target, as the balance is only what's left. For the
  same reason, an income's page says "Its whole target is saved" and not that it has reached its target.
- It counts spending from the day it was chosen. The form has that day, to include what was booked before. Once the
  target's day is over, the form suggests today, so that the next vacation starts over.
  That day also works when it's before Kyeeper knew the envelope's balance. It had no effect at first, and he expected it to.
- Its target can't come again: every month, that would be a fixed amount.

## One income

kyeotic asked for a page of its own for each income, to see how it will behave when it's received: which envelopes it
funds next, and with how much.

At first the total stood under the income's name with only a small line below it, and he didn't find it on the page. So
a label right above the number says that it's the total taken from the next deposit.

He also asked for the last deposit and what's expected to be safe to spend after the next one, to see whether he has
committed more than he earns.

Chosen while building it:

- A click on the income's name on `/budget` leads there. The panel on top looks like [an envelope's](#one-envelope),
  with what the next deposit adds as the large number. Its pencil opens what Edit does on `/budget`.
- What the next deposit should be is his rule: the average of the last three, without
  [unusual ones](../envelopes.md#what-the-next-one-will-add). At first it was like the one before the last, because the first and
  the second of a month can differ. The page says how many it's the average of, and which it left out.
- What's left of the next deposit after funding has a line of its own, red when the envelopes take more than it brings.
  Safe to spend alone wouldn't show that, as money from before can cover it.
- Envelopes that get nothing come last, under a heading of their own, and each says why.
- One can choose the day the deposit arrives, because it changes the amounts: a deposit that is the last before a bill
  brings all that's missing. It starts with the day the deposit is expected. The choice is in the address, so a reload
  keeps it.
- The page says the time it's as of, and that spending changes it. It has no button that funds outside the pencil's form.
- Balances are shown before and after the deposit. The bar and the target's day are those after it.

## Targets and spending

kyeotic asked for the target amounts, spending types and spending categories that Beacon has, and that an
envelope can have several categories that map to it on their own.

Chosen while building it:

- The target is under the balance, with a thin bar for how much of it is there. The bar is marigold, because
  green and red are for money that comes and goes. Being behind isn't marked.
- An envelope can have categories and merchants at once. In Beacon it's one or the other. A merchant wins, as
  it says more about a transaction.

## Groups

kyeotic asked for groups, such as Utilities for electric, gas, garbage and water, that look like the days in the
[transaction list](transactions.md#grouped-by-day). They use the same heading, but larger: he found a group's name smaller than those of its envelopes.

He also asked that a click on a group's heading folds its envelopes away, and to drag envelopes between groups.
The heading has the group's total balance and the total of its targets, which he asked for too.

Chosen while building it:

- One types a group's name in the envelope's form, which suggests the ones there are, or makes one with the plus. There is no
  page for groups.
- A group stays when its last envelope leaves, as one may drag another into it. It says that it's empty, with a
  button to remove it. One that has only archived envelopes is only among those.
- One drags an envelope by the dots before its name, so that a finger can still scroll the page and a click on the
  name still opens it. A drop saves at once. Within a group the order stays alphabetical, so the whole group lights
  up and not a place in it. "No group" shows up during a drag, also when every envelope is in one.
- The page scrolls when the pointer is near its edge. The dots are gone in edit mode and while an envelope's form is
  open, because a move loads the list again and what was typed there would be lost.
- Groups are in alphabetical order. Envelopes without one are last, under "No group". Without any group,
  there are no headings.
- Beacon's color is a stripe on the heading, and its emoji is part of the name. A strongly colored heading would
  compete with the amounts. The color can't be changed in Kyeeper yet.
- Every group starts open. The browser remembers which are folded, so another device doesn't know.
- The arrow is the one of [safe to spend](safe-to-spend.md).
- An overspent envelope lowers its group's total, as it does the page's. The other sum says "Targets" and not "of",
  and has no bar: an envelope without a target is only in the balance, so the two can't be compared. A sum that no
  envelope has a part in is left out.
- Envelopes with and without a balance are in one list. They were two at first, which would have torn groups
  apart. What a missing balance means is explained in the form.

## Renaming

kyeotic couldn't find how to change the name of an envelope or a group. He asked for one pencil at the top that puts
the whole page in edit mode, instead of one on each group.

Chosen while building it:

- Every name becomes a field, and one Save changes them all or none. The rest of an envelope stays in its own
  form, whose Edit button is gone in the meantime, as is the one that adds an envelope.
- Save and Cancel stay at the bottom of the screen, because the list is long on a phone.
- A group keeps its color, and stays folded if it was. Its archived envelopes are renamed too.
- Two groups can't get the same name, as they couldn't be told apart afterwards. The envelope's form is there to
  move an envelope to another group.
- The pencil is off while an envelope's form is open, as what was typed there would be lost.

## Balances

- An overspent envelope is below zero and red, as he confirmed. Other balances are in ink, not green:
  green is for money that comes in.
- He settled that Kyeeper's rule wins over Beacon's bucket. What is in no envelope is
  [safe to spend](safe-to-spend.md), on the home page.
- Beacon's envelopes say "Not set" until he gives them a balance or imports it.
- One Save button covers everything about an envelope. Moving money is apart from it, as it changes two.
- An archived envelope is folded away below the others, and isn't offered for transactions.

## One envelope

A click on an envelope's name leads to the [home page's list](transactions.md#the-home-page) with only its
transactions. kyeotic found that confusing under safe to spend. He asked for the envelope's balance and target there,
and for a way to edit it.

Chosen while building it:

- A panel for the envelope takes the place of safe to spend, wherever the filter was chosen. It looks the same, with
  the balance as the large number, and has everything that the envelope's row has on `/budget`.
- The pencil opens the same form as on `/budget`, in the panel. Moving money and the history are in it too.
- The balance follows when a transaction in the list gets another envelope. The form then starts over, as the
  transactions' [edit form](transactions.md#the-edit-form) does.
- "Budget" above the name leads back to all of them.

He asked later to see what was spent as well, "like a sum" with the target at the bottom, and only for a total target:
the others are for things such as monthly bills, where a sum of what was spent says nothing.

- What's in the envelope, what was spent and what's still to save add up to the target. He named the first two. Without
  the third, the lines wouldn't add up.
- When more was saved than the target, that line says so and is below zero.
- "No envelope" and Beacon's Free-to-Spend keep safe to spend, because that's what the money in neither is.

## Credit cards

kyeotic asked for Beacon's credit card integration: "there will be envelopes for the credit card debt." He
agreed to these:

- Each of his cards gets an envelope of its own, so that it can be compared with the bill. Two cards can share
  one, but nothing suggests it.
- It starts with everything the card owes, and not only with what he has set aside, as in Beacon. Safe to spend
  drops once and is right from then on.
- There is no hold on a payment, no "Release now" and no matching of refunds to purchases.

Chosen while building it: the envelope is chosen beside the card on `/accounts`, where other accounts are marked
as checking or savings. The envelope looks like any other on `/budget`.

New charges seemed not to reach the envelope, because its [page](#one-envelope) listed only the payments. He asked for
the card's transactions there too, with a toggle that's on by default and that only these envelopes have: "Include
linked credit card transactions". Chosen while building it:

- Only what changed the envelope is listed, so nothing from before the card was linked. A payment is there once, as it
  left checking, and not again as it reached the card.
- A row is the same as in every list: the amount is red, as it's spending, and the envelope is the one it was spent from.
- The toggle is in the address, as the filters are, so it's on again the next time the envelope is opened.

## Bringing buckets over from Beacon

He asked whether a script could collect his buckets, instead of a screenshot of each. He agreed that vaults
arrive archived, that a credit card's bucket comes with its balance, and that partial spending stays behind.
He has one income, so all envelopes get the same.

- It's folded away below the envelopes, because it's rarely needed.
- A table shows what goes where before anything changes. Each row has the envelope it fills, to correct, and
  says what can't be brought over.
