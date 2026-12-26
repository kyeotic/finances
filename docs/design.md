# Design

Why KyFy's UI looks and works the way it does, to keep new pages consistent with it. This page has what
applies everywhere. Each area has a page of its own: read one only when you change that area.

| Page | Read it when you change |
|---|---|
| [`design/transactions.md`](design/transactions.md) | the transaction list, its day groups, names, notes and logos, or the edit form |
| [`design/categories.md`](design/categories.md) | the category picker, folder colors or recent categories |
| [`design/transfers.md`](design/transfers.md) | how internal transfers are shown, marked or filtered |
| [`design/webhooks.md`](design/webhooks.md) | the webhooks on `/accounts` |
| [`design/envelopes.md`](design/envelopes.md) | the Envelopes page, income or funding rules |
| [`design/safe-to-spend.md`](design/safe-to-spend.md) | the number KyFy opens on, or how accounts are marked as checking or savings |
| [`design/reports.md`](design/reports.md) | a report, or the list of transactions it opens |

Each section starts with what kyeotic asked for. The rest was chosen while building it, and is easier to
change. A new area gets its own page in `docs/design/` and a row here.

## Principles

kyeotic asked for an app that doesn't look stock and is as pretty as possible, and for editing that
takes the fewest possible clicks. The most common edit gets the shortest path: today that's the
category.

Two rules follow from the data. The page never shows something no source said, such as a time of
midnight. And it stays quiet about bookkeeping: a row shows what helps to recognize a transaction, and
the edit form has the rest.

## Color

kyeotic asked for amounts in green when money comes in and red when it leaves the account.

- Strong green and red mean money, so nothing decorative uses them. Error messages share the red. kyeotic
  asked for one more use: the button that removes a bank is red, with a trash icon.
- Everything else is navy ink on cool, pale paper, with marigold as the only accent, for things such as
  the current page, focus, checkboxes and "Edited". Why marigold and not another color wasn't recorded.
- Pale tints tell merchants and category folders apart. They are weak enough not to compete with the
  amounts. A diagram has them a little stronger, as there they are the picture.
- An amount also has a plus or minus sign, so it reads without color.
- Light or dark follows the system. The colors are variables at the top of `crates/ui/style.css`, and
  a new page should use those.

## Logo

kyeotic asked for a dollar sign fused with the letter K, and picked this one over a dozen others: a solid
navy K on a marigold tile, leaning 10°, with one bar that shows above and below the stem. He wanted the
bar to disappear behind the letter and not cross it, a narrow K and a thick bar.

- `crates/ui/assets/icon.svg` is the only source. The browser tab and the name on each page use it as it
  is. After changing it, run `just icons` for the PNGs: one for browsers without SVG icons, one for an iOS
  home screen.
- It's one color on one color, so it looks the same in light and dark and stays readable at 16px.
- The iOS home screen icon has the colors swapped, a marigold K on navy, in light mode too. iOS takes a single
  image from a web app and makes the dark icon itself: it cuts out the K and puts it on a near-black tile,
  where a navy K disappears. An installed icon never updates: remove KyFy and add it again.

## Font

The font is Instrument Sans, served by the app because the browser loads nothing from other sites. The
first pick, Schibsted Grotesk, spaced out money figures. Of nine fonts compared on amounts, this one
was chosen for keeping them tight and lined up. Amounts use its equal-width digits, so columns align.

## Phones

A table row becomes a card, so that no page scrolls sideways, and a dialog becomes a sheet at the bottom
of the screen. Text fields are at least 16px, because iOS zooms in on smaller ones.
