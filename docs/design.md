# Design

Why Kyeeper's UI looks and works the way it does, to keep new pages consistent with it. This page has what
applies everywhere. Each area has a page of its own: read one only when you change that area.

| Page | Read it when you change |
|---|---|
| [`design/transactions.md`](design/transactions.md) | the transaction list, its filters, day groups, names, notes, envelope picker and logos, or the edit form |
| [`design/categories.md`](design/categories.md) | the category picker, folder colors or recent categories |
| [`design/transfers.md`](design/transfers.md) | how internal transfers are shown, marked or filtered |
| [`design/webhooks.md`](design/webhooks.md) | the webhooks on `/accounts` |
| [`design/envelopes.md`](design/envelopes.md) | the Budget page, envelopes, income or funding rules |
| [`design/safe-to-spend.md`](design/safe-to-spend.md) | the number on top of the home page and on the Budget page, or how accounts are marked as checking or savings |
| [`design/notifications.md`](design/notifications.md) | the notifications for new charges, or where they're turned on |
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
- Outside the app icon, the UI uses navy ink on cool, pale paper, with marigold as the only accent for
  the current page, focus, checkboxes and "Edited". Why marigold and not another color wasn't recorded.
- Pale tints tell merchants and category folders apart. They are weak enough not to compete with the
  amounts. A diagram has them a little stronger, as there they are the picture.
- An amount also has a plus or minus sign, so it reads without color.
- Light or dark follows the system. The colors are variables at the top of `crates/ui/style.css`, and
  a new page should use those.

## Logo

Kye is Kyeeper's dragon. kyeotic wanted a dragon asleep on its treasure and all three drawings in six
colors. He picked Lagoon Coin Stack for light mode and Midnight Star Coin for dark mode.

- Accounts → App icon shows the two choices. Open either one to see the same 18 icons in the same order.
  Changes apply at once. This browser remembers the two choices separately, like folded groups on Budget.
- The name on each page uses the full drawing. The browser tab uses a simpler drawing so the eye and
  gold still show at 16px. Both follow the system when it switches modes.
- `crates/ui/assets/icons/` holds each pair of SVGs. After editing them, run `just icons` and commit
  the generated dark Star Coin SVGs, 32px tab PNGs and 180px Home Screen PNGs.
- iOS keeps one Home Screen image from installation. With Dark icons, iOS 26.5 blackens the light
  Star Coin tiles without lightening Kye. For Marigold, Lilac, Peach and Jade Star Coin, `just icons`
  swaps the dragon and tile colors and uses Midnight's outline to separate Kye from the gold.
  The Dark picker, header and tab use those colors. Light keeps the original artwork. The picker
  previews the mode being edited, and the Home Screen uses the dark artwork in both modes.
  To replace an installed icon, add Kyeeper again from Safari in the mode you want.

## Font

The font is Instrument Sans, served by the app because the browser loads nothing from other sites. The
first pick, Schibsted Grotesk, spaced out money figures. Of nine fonts compared on amounts, this one
was chosen for keeping them tight and lined up. Amounts use its equal-width digits, so columns align.

## Phones

A table row becomes a card, so that no page scrolls sideways, and a dialog becomes a sheet at the bottom
of the screen. Text fields are at least 16px, because iOS zooms in on smaller ones.

## The installed app

kyeotic wants Kyeeper on his iPhone's home screen to stay an app: no link inside it may bring up Safari's bars.

- `crates/ui/assets/app.webmanifest` says that every page belongs to the app (`"scope": "/"`). Without it, iOS
  goes by the page the icon was added from. An icon added from the home page was fine, but one added from
  `/accounts`, where the app icon is chosen, showed Safari's bars on Budget and Reports.
- An icon also opens the home page now, wherever it was added from. One from before the manifest keeps opening its
  own page. iOS saves the manifest when it next starts the app, so the bars can show once more in that start and are
  gone from the one after.
- The link to the manifest needs `crossorigin="use-credentials"`. Browsers fetch a manifest without cookies
  otherwise, and Cloudflare Access would answer with its login.

## Back and forward

kyeotic found Kyeeper hard to navigate from his iPhone's home screen, where iOS shows no back or forward button. He
asked for small ones, only in the installed app and only on iOS, in the empty space at the top right.

- No setting brings the browser's buttons back. `"display": "minimal-ui"` in a web manifest asks for them, but iOS
  doesn't support it. Android has its own way back.
- `navigator.standalone` tells the installed app from Safari, and only Safari has it. The standard `display-mode`
  would match an app on Android too. A Mac has `standalone` too, but no touch screen.
- They scroll away with the top of the page, so they never cover a transaction. A tap on the iPhone's status bar
  scrolls back up. iOS's own swipe from the edge of the screen is reported to work in installed apps, but wasn't
  tested here.
- A button with nowhere to go is faded, and both are gone while neither has: on the home page of an app that was
  just opened.
- When the app was opened on another page, back leads to the page above it: `/budget` for an income, the home page for
  the rest.

## New versions

kyeotic asked that Kyeeper on his iPhone's home screen updates itself, because an app there has no way to
reload, and iOS keeps it in memory for days. An update must not lose anything he's in the middle of.

- The app looks for a new version when it starts, when the user comes back to it and when they go to another
  page. kyeotic asked for only these, and for nothing that polls in the background. If the server can't be
  reached, it tries twice more, 3 seconds apart.
- It compares the files that the server's page names with its own, so only a change to the UI counts.
- It fetches the new files first, then reloads. If the user has touched the app by then, it waits for the
  next of those moments. The page, its filters and how far down it was stay the same. Nothing announces it.
- It waits while a dialog or an edit form is open, something is typed in a field, or a change is being saved.
  `EDITING` in `crates/ui/src/update.rs` says how it knows. A form that opens for editing has the class
  `edit`, and a text field that's always there has a placeholder. Something new that a reload would lose
  needs one of those, or a place in `EDITING`. `asking` is there for the phone's question about notifications.
- There is no service worker. Kyeeper needs the server anyway, and Cloudflare Access's login gets in the way of one.
  [Notifications](notifications.md#how-its-sent) work without one.
- When Access's login has run out, the same reload leads to it, as nothing in the app works until then.
