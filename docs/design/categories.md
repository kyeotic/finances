# Design: categories

Part of KyFy's [design](../design.md).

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
