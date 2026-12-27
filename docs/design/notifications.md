# Design: notifications

Part of Kyeeper's [design](../design.md). When they come and how they're sent is in
[`docs/notifications.md`](../notifications.md).

kyeotic asked for a notification for every charge, with its amount and what's left. "A charge should only show the amount
remaining in the envelope or the amount remaining in the safe to spend, depending on whether it was in an envelope",
because one from an envelope doesn't change safe to spend. With made-up amounts:

> **$42.10 · Corner Market**
> Groceries: $157.90 left

> **$30.00 · Gas Station**
> Safe to spend: $721.80

Chosen while building it:

- The amount is first, because a locked phone may cut the title off. It has no minus sign: only charges come.
- An overspent envelope says "$12.00 overspent". What went over does come out of safe to spend, but there's still only
  the envelope's number.
- An envelope without a balance has nothing to show, and safe to spend doesn't count it, so its charges show safe to spend.
- It says nothing about pending. If the amount changes when it posts, no second one comes.
- Safe to spend from a balance over 2 days old has "(old balance)" after it, where the app grays it out.
- A tap opens the home page, which has safe to spend and the charge near the top of the list.
- The switch is on `/accounts`, after the banks that the charges come from. It's for one device, because iOS asks on each.
- Turning them on sends the first one at once, "Notifications are on". A real one may take a day, and until then nobody
  would know whether they arrive.
- The page says that one is often hours late, so that a late one doesn't look broken.
- Where they can't work, the page says what to do: open Kyeeper from the Home Screen, or allow them in the phone's settings.
