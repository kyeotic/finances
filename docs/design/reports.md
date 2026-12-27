# Design: reports

Part of Kyeeper's [design](../design.md). What a report counts is in
[`transactions.md`](../transactions.md#reports).

## Money flow

kyeotic asked for this one, the first report at `/reports`:

- A Sankey diagram. Money comes in from the left, joins into a total, and splits into the categories on
  the right, with subcategories as parts of them.
- One can choose the period: a month, the whole of this year or an old one, or all time. It starts with
  the current month.
- Categories can be hidden.
- What a period has left over is called **Surplus** and is green. What it is short of, the **Shortfall**, is
  red.
- A click on a category lists its transactions, the latest or the largest first. The list
  is the one on the home page, so that editing works the same.
- The list is below the report, which has all the height it needs. Only the page as a whole scrolls, never
  a part of it. A second click on the category closes the list, which then takes no room.
- He turned down two other layouts: a dialog, because it floated over the page and the category picker
  floated over it in turn, and a list in the lower half of the window that scrolled by itself.

He calls the folders categories, and what is in them subcategories.

Chosen while building it:

### The diagram

- What came in and what went out are rarely equal. The difference is the **Surplus**, on the right, or the
  **Shortfall**, on the left. It doesn't say "savings", as Kyeeper doesn't know where the money went or came
  from. Its bar and amount are in the strong red or green of money, which no category has. It has no plus or
  minus, as its name says which it is, and it can't be opened.
- A category is on one side, with its sum. A refund therefore makes its category smaller, and a category
  with more refunds than purchases is on the left. The line under the diagram says so, because "Money in"
  and "Money out" are then less than what came in and went out.
- Transactions without a category are **No category**, in gray, on both sides. A missing paycheck and a
  missing purchase have nothing to do with each other, so they aren't one sum.
- The left side has no folders: there are only a few categories on it.
- The largest folders are on top, and the largest categories in each. A strip's height is its amount, but
  every category has at least a line of text. A usual month is about a screen
  and a half, and all time is over two. The small ones are at the bottom, not merged into "Other", which
  would hide what he may want to open.
- Amounts are in whole dollars. The exact ones are in the tooltip, the list and the totals above.
- The colors are those of the [category folders](categories.md#folder-colors).

### On a phone

kyeotic found it squished, with categories and subcategories hard to tell apart. He suggested scrolling the
diagram sideways, then a background or margin that ties each category to its subcategories, which is what it has.

The diagram keeps its direction, and gets narrow. A folder is a card: its name is on top, on the folder's
color, as there is no room between the columns, and its categories are below it, further in. What has no
folder has no card. The whole line of a name can be tapped. Long names are cut off; the list has them in full.

### Periods

One menu has them all, and the arrows beside it go to the month or year before or after. "This year" is
the current year. It was called "Year to date" until kyeotic asked for the whole year, which it already showed.

### Hiding

- With a mouse, a crossed-out eye beside a name hides it. On a phone, the button is in its list.
- What is hidden counts nowhere, also not in the totals. It stays above the diagram with its amount, so
  that a total that looks wrong explains itself. A click there shows it again.
- The period, what is hidden and the open list are in the page's address. Back and a reload keep them, but
  the link in the menu starts over. To leave something out for good, there is "Exempt from analysis".

### The list

A click on a category doesn't scroll the page, even if the list opens out of sight below the diagram. It did
at first, and kyeotic had that taken out. Only the links to older or newer transactions go to the top of the
list, as on the home page.

The open category is underlined and its strip is darker. Clicking another one swaps the list. It stays
open in another period, to compare months, and closes when all of it is hidden. By amount, there are no
days to group by, so each row has its date.

A transaction that gets another category, or becomes exempt or a transfer, leaves the list at once if it no
longer belongs there. The diagram changes too. On the home page such a row still stays until
the list is loaded again, which a change to the merchant's other transactions does.
