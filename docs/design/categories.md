# Design: categories

Part of Kyeeper's [design](../design.md).

## The category picker

kyeotic designed this one:

- A right-click on a transaction's category opens it.
- It shows every category as a tree: already expanded, indented and color coded.
- One click on a category saves it and closes the picker.
- The five categories set most recently are at the top.
- "Exempt from analysis" is in it too, and using that doesn't close it. "Internal transfer" was added
  next to it later and works the same way.

Chosen while building it:

- A left click still filters the list by that category. On a transaction without one, it opens the
  picker, as there is nothing to filter by.
- On a touch screen a tap opens it, because iOS has no right-click. Filtering by category is then only
  in the menu above the list.
- The tree runs in columns, because his 90 categories in 23 folders would need scrolling in one. On a
  short window it gets wider and tighter for the same reason. On a phone it's a sheet at the bottom, with
  larger rows, and does scroll.
- It opens at the pointer, moved only as far as it takes to fit in the window.
- It has no search box and no arrow keys, to keep it simple. Add a search box if the list outgrows the
  window.
- The checkboxes save at once, since the picker has no Save button. If saving fails, the checkbox goes
  back and the picker says why.

## Changing a merchant's other transactions

kyeotic asked to recategorize all earlier or all later transactions of a merchant, and for exceptions
that survive it: a recategorization makes a new default, which a choice for a single transaction
overrides, even if the default changes later. How that works is in
[`transactions.md`](../transactions.md#a-merchants-default-category).

He also set the order of the options: "Only this one", which is the default, then "All", because these two
will be used most, then "Earlier too" and "Later too".

Chosen while building it:

- The options are above the categories. The picker opens with the default every time, whatever was chosen
  last, so that changing many never happens by habit.
- Earlier and later are counted from the transaction, not from today. In his history, few merchants have
  several categories, and most of those changed once, on some day. "Later too" on the first transaction
  after such a change does exactly that.
- Before the click, a line says how many others change, and which categories they have now. It's what
  shows that a shop that sells many things was sorted by hand. The line has room for two lines of text, so
  that the categories don't move under the pointer.
- Choosing a category for "Only this one" is the only way to make an exception. There was a "Keep this
  category" checkbox too, to protect a transaction before changing the others from another one. kyeotic
  found it confusing: one always changes the transaction one clicked, and maybe others with it. To keep
  an odd one, change them all and then set that one back.
- The list doesn't mark exceptions. The edit form does, with "Edited" beside the category.

## Folder colors

Each folder has a color, which its categories have in the list as well, so the two can be matched. The
colors are 137.5° apart on the color wheel, in the folders' alphabetical order. Folders next to each
other therefore always differ clearly, though with 23 of them some distant ones look alike.

The cost is that a new folder shifts the colors of those after it. Colors in the order the folders were
made would stay put, but neighbors could then look the same.

## Recent categories

kyeotic leaned towards a new table for these, and left open a "last updated" time on the categories. It
became the second, `categories.last_set_at`: it gives the same five with less to maintain. A table would
pay off if the history of changes were needed, for example to suggest categories.

Only the user choosing a different category counts, in the picker or the edit form. Imports don't.
