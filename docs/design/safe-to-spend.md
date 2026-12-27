# Design: safe to spend

Part of Kyeeper's [design](../design.md). How it's worked out is in [`docs/safe-to-spend.md`](../safe-to-spend.md).

kyeotic asked for the number, and settled what's in it:

- "It's just balance minus envelopes." The first proposal also took off what's owed on cards and bills due
  before the next income. He turned both down: envelopes will hold the money for cards, and a paycheck is
  assumed to fill those of bills.
- Accounts are marked as checking or savings, and savings don't count. That also lets him leave out Fidelity
  until it's linked.
- It's "the true focus": the home page is this number and the [transactions](transactions.md#the-home-page), which
  lost their own tab.
- It's a panel of its own, as in Beacon, and as wide as the page. He turned down a narrower one. A toggle in its
  corner shows the total in checking and the total in envelopes as rows of a table, with the names on the left
  and the amounts on the right. The page listed each account and envelope at first.
- A tap anywhere on the panel does the same as the toggle, whose arrow is a small target on a phone.
- In the rows, an amount above zero is green and one below zero is red.

Chosen while building it:

- The name at the top of every page leads to it.
- A small card on [`/budget`](envelopes.md#the-page) has the number as well.
- A list with only one envelope's transactions has [that envelope](envelopes.md#one-envelope) in its place.
- The panel is as white as the others.
- The toggle starts closed. When an envelope is overspent, it says that it counts as zero, because the total
  then isn't the one on `/budget`.
- A change to a transaction works the number out again, as it may move money between envelopes.
- The number itself is in ink and not green, which is for money that comes in. Below zero it's red.
- It's gray when a balance is over 2 days old. The page says from when the oldest one is, and whether the
  bank wants a new login.
- A checking account without a balance is "Unknown" and left out, and the page says so. It also says how many
  envelopes have no balance, because the number is then too high.
- It has no refresh button. kyeotic had it removed once Kyeeper fetched by itself. On a phone,
  [pulling the page down](transactions.md#pulling-down-to-refresh) shows what Kyeeper has by now. The paid one is under each
  bank's times on `/accounts`, as those are what it changes, and he asked for a big warning. The bank's other
  two buttons stay side by side, so that going down the list never changes which one is under the pointer.
- Whether the bank takes pending charges out of a balance is a checkbox under each checking account on `/accounts`.
  kyeotic asked for it, and for it to be on by default. Savings and cards don't have it, as their balance isn't used.
- The choice of checking or savings is beside each account on `/accounts`. A card has its
  [envelope](envelopes.md#credit-cards) there.
