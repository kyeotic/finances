# Design: internal transfers

Part of Kyeeper's [design](../design.md).

kyeotic asked for a second on or off setting for money that moves between two of his accounts, because
it's neither spending nor income, and a report on one account would show it as a loss. Kyeeper should
detect these where it can, with a checkbox for the rest. His rule: "as long as money is going from one
of my accounts to another of my accounts, it should count as an internal transfer, regardless of the
type of account." How they are detected is in [`transactions.md`](../transactions.md#internal-transfers).

Chosen while building it, and shipped with his go-ahead:

- The "Internal transfer" checkbox is in the category picker and the edit form, beside "Exempt from
  analysis". It shows what Kyeeper detected, and changing it overrides that. The edit form then marks it
  "Edited", to tell his answer from a detected one.
- Under the name, a row says "Transfer to" or "Transfer from" and the other account, so that detection
  can be checked at a glance. It says only "Internal transfer" if Kyeeper has no other side for it.
- A filter above the list offers "No transfers" and "Only transfers", to review what was detected and to
  see totals without transfers. The count, money in and money out follow the filter. By default they include
  transfers.
- It's separate from "Exempt from analysis", and a transaction can be both. A transfer is a fact that
  Kyeeper can detect; exempt is a choice that only the user makes.

The known costs: "Internal transfer" alone doesn't say why the other side is missing, and the list
doesn't show whether a mark was detected or set by hand. In the picker, the other side's row updates only
once the picker closes.
