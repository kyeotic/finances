# Design: safe to spend

Part of KyFy's [design](../design.md). How it's worked out is in [`docs/safe-to-spend.md`](../safe-to-spend.md).

kyeotic asked for the number, and settled what's in it:

- "It's just balance minus envelopes." The first proposal also took off what's owed on cards and bills due
  before the next income. He turned both down: envelopes will hold the money for cards, and a paycheck is
  assumed to fill those of bills.
- Accounts are marked as checking or savings, and savings don't count. That also lets him leave out Fidelity
  until it's linked.

Chosen while building it:

- KyFy opens on it, where it had only its name and the links. The name at the top of every page leads there.
- What it's made of is right below, open. Each account and envelope leads to its transactions.
- It's in ink and not green, which is for money that comes in. Below zero it's red.
- It's gray when a balance is over 2 days old. The page says from when the oldest one is, and whether the
  bank wants a new login.
- A checking account without a balance is "Unknown" and left out, and the page says so. It also says how many
  envelopes have no balance, because the number is then too high.
- It has no refresh button. kyeotic had it removed once KyFy fetched by itself. The paid one is under each
  bank's times on `/accounts`, as those are what it changes, and he asked for a big warning. The bank's other
  two buttons stay side by side, so that going down the list never changes which one is under the pointer.
- The choice of checking or savings is beside each account on `/accounts`. A card has its
  [envelope](envelopes.md#credit-cards) there.
