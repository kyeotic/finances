# Design: webhooks

Part of Kyeeper's [design](../design.md). How they work is in
[`docs/deployment.md`](../deployment.md#webhooks).

kyeotic asked for a Webhooks section on the Accounts page, where webhooks are created and managed. Each has a
receiver, picked from a list, that processes what arrives. Amazon is one of the receivers and has no section
of its own. He also asked for the secret to be saved there, and not in `.env`.

- The list shows each webhook's name and receiver, and says "Needs a secret" until it has one.
- The other service makes the secret, and needs the address first. So creating a webhook opens its form, with
  the address to copy and the field for the secret.
- A saved secret is never shown again. The form says that there is one, and a new one replaces it.
- Under the list of receivers is a sentence on what the chosen one does.
- Opening a webhook shows what failed in the last 30 days, which kyeotic asked for: the email's subject, the
  reason, and when. The list of webhooks says how many, so he sees it without opening one.
- He also asked for a debug receiver, for whoever builds the next one to look at. What it kept is listed the
  same way, and the list of webhooks says how many. Each opens as plain JSON in a new tab: an email's HTML is
  never shown as a page, because a stranger wrote it.
