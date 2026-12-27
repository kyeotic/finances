// Saves the logos of your merchants from Beacon Budget's web app, for Kyeeper to import. Paste it into the
// browser's console at https://app.dasbudget.com. It reads the copy of your transactions that Beacon
// keeps in this browser, and downloads the logos the way Beacon does. The file has merchants' names and
// logos, and nothing else.
(async () => {
  const done = (request) =>
    new Promise((resolve, reject) => {
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });

  // Each merchant's logos, and on how many of its transactions they are.
  const found = new Map();
  let transactions = 0;
  for (const { name } of await indexedDB.databases()) {
    if (!name.startsWith("dasbudget_local_")) continue;
    const db = await done(indexedDB.open(name));
    for (const { store, value, deleted } of await done(db.transaction("entry").objectStore("entry").getAll())) {
      if (store !== "transactions" || deleted || !value?.name) continue;
      transactions++;
      if (!value.logo_url?.startsWith("https://")) continue;
      const merchant = value.name.trim();
      const urls = found.get(merchant) ?? found.set(merchant, new Map()).get(merchant);
      urls.set(value.logo_url, (urls.get(value.logo_url) ?? 0) + 1);
    }
    db.close();
  }

  // Different logos under one name mean different shops, unless most agree.
  const merchants = {};
  for (const [merchant, urls] of found) {
    const total = [...urls.values()].reduce((a, b) => a + b, 0);
    const [url, n] = [...urls].sort((a, b) => b[1] - a[1])[0];
    if (n * 2 > total) merchants[merchant] = url;
  }

  const images = {};
  const waiting = [...new Set(Object.values(merchants))];
  const hosts = {};
  for (const url of waiting) hosts[new URL(url).host] = (hosts[new URL(url).host] ?? 0) + 1;
  const all = waiting.length;
  let failed = 0;
  const download = async () => {
    for (let url; (url = waiting.pop()); ) {
      try {
        const proxied = "https://api.dasbudget.com/api/image-proxy?url=" + encodeURIComponent(url);
        let resp = await fetch(proxied);
        if (resp.status === 429) {
          await new Promise((r) => setTimeout(r, 1000 * (Number(resp.headers.get("retry-after")) || 5)));
          resp = await fetch(proxied);
        }
        if (!resp.ok) throw resp.status;
        const reader = new FileReader();
        const read = new Promise((resolve) => (reader.onload = resolve));
        reader.readAsDataURL(await resp.blob());
        await read;
        images[url] = reader.result.split(",")[1];
      } catch {
        failed++;
      }
    }
  };
  await Promise.all([1, 2, 3, 4].map(download));

  console.log(
    `${transactions} transactions, ${Object.keys(merchants).length} merchants with a logo, ` +
      `${all - failed} of ${all} logos downloaded. They come from:`,
    hosts,
  );
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([JSON.stringify({ merchants, images })], { type: "application/json" }));
  link.download = "beacon-logos.json";
  link.click();
})();
