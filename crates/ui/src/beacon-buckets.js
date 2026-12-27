// Saves your buckets from Beacon Budget's web app, for Kyeeper to import. Paste it into the browser's console
// at https://app.dasbudget.com. It only reads the copy of your budget that Beacon keeps in this browser, and
// sends nothing anywhere. The file has the names, balances and rules of your buckets. The summary in the
// console has only counts.
(async () => {
  const done = (request) =>
    new Promise((resolve, reject) => {
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });

  // Beacon's records by store and ID. If two of its databases have one, the latest counts.
  const stores = { buckets: {}, bucket_groups: {}, funding_schedules: {}, categories: {}, accounts: {} };
  for (const { name } of await indexedDB.databases()) {
    if (!name.startsWith("dasbudget_local_")) continue;
    const db = await done(indexedDB.open(name));
    for (const { store, value, deleted } of await done(db.transaction("entry").objectStore("entry").getAll())) {
      const records = stores[store];
      if (!records || deleted || value?.id == null) continue;
      const other = records[value.id];
      if (!other || (value.updated_at ?? "") > (other.updated_at ?? "")) records[value.id] = value;
    }
    db.close();
  }
  const current = (store) => Object.values(stores[store]).filter((r) => !r.removed_at);
  const pick = (record, fields) => Object.fromEntries(fields.map((f) => [f, record[f] ?? null]));

  const RULE = ["schedule", "schedule_desc", "schedule_date", "schedule_next_date"];
  const BUCKET = [
    ...["id", "context_id", "name", "kind", "bucket_group_id", "color", "notes", "paused"],
    ...["target_amount", "current_amount", "balance_cap", ...RULE],
    ...["funding_schedule_id", "contribution", "next_contribution", "off_track"],
    ...["merchants", "partial_spend"],
  ];
  const buckets = current("buckets").map((b) => {
    const inside = Object.fromEntries((b.categories ?? []).map((c) => [c.id, c.name]));
    const ids = b.category_ids ?? Object.keys(inside);
    const categories = ids.map((id) => stores.categories[id]?.name ?? inside[id] ?? `unknown ${id}`);
    return { ...pick(b, BUCKET), categories };
  });
  const groups = current("bucket_groups").map((g) =>
    pick(g, ["id", "context_id", "name", "emoji", "color", "kind", "position"]),
  );
  const schedules = current("funding_schedules").map((s) =>
    pick(s, ["id", "context_id", "name", "amount", "paused_at", ...RULE]),
  );
  const accounts = current("accounts").map((a) => pick(a, ["id", "context_id", "name", "mask", "type", "active"]));

  if (!buckets.length) {
    console.log("No buckets found. Wait until Beacon shows them on this page, and run the script again.");
    return;
  }

  const count = (records, describe) => {
    const counts = {};
    for (const r of records) counts[describe(r)] = (counts[describe(r)] ?? 0) + 1;
    return Object.entries(counts)
      .sort((a, b) => b[1] - a[1])
      .map(([what, n]) => `${n} ${what}`)
      .join(", ");
  };
  // How often, without the days.
  const often = ({ schedule }) => {
    const part = (name) => schedule?.match(new RegExp(`${name}=([A-Z0-9]+)`))?.[1];
    const every = Number(part("INTERVAL") ?? 1);
    return part("FREQ") ? part("FREQ").toLowerCase() + (every > 1 ? ` x${every}` : "") : "without a date";
  };
  const spending = (b) =>
    [b.merchants?.length && "merchants", b.categories.length && "categories"].filter(Boolean).join(" and ") || "nothing";
  const known = new Set(groups.map((g) => g.id));
  const incomes = new Set(schedules.map((s) => s.id));
  const lost = (field, ids) => buckets.filter((b) => b[field] && !ids.has(b[field])).length;
  console.log(
    [
      "Kyeeper summary, only counts:",
      `${buckets.length} buckets: ${count(buckets, (b) => b.kind)}`,
      `budgets: ${new Set(buckets.map((b) => b.context_id)).size}`,
      `contribution: ${count(buckets, (b) => (b.funding_schedule_id ? b.contribution : "not funded"))}`,
      `target: ${count(buckets, (b) => (Number(b.target_amount) ? "set" : "zero"))}`,
      `due: ${count(buckets, often)}`,
      `spent by: ${count(buckets, spending)}`,
      `partial spending: ${count(buckets, (b) => (b.partial_spend ? "on" : "off"))}`,
      `stops at a balance: ${buckets.filter((b) => b.balance_cap != null).length}`,
      `paused: ${buckets.filter((b) => b.paused).length}`,
      `below zero: ${buckets.filter((b) => Number(b.current_amount) < 0).length}`,
      `with notes: ${buckets.filter((b) => b.notes).length}`,
      `for card payments: ${buckets.filter((b) => b.categories.some((c) => /credit card/i.test(c))).length}`,
      `${groups.length} groups: ${count(groups, (g) => g.kind)}`,
      `${schedules.length} funding schedules: ${count(schedules, often)}`,
      `accounts: ${count(accounts, (a) => a.type)}`,
      `missing: ${lost("bucket_group_id", known)} groups, ${lost("funding_schedule_id", incomes)} schedules, ` +
        `${buckets.flatMap((b) => b.categories).filter((c) => c.startsWith("unknown ")).length} categories`,
    ].join("\n"),
  );

  const link = document.createElement("a");
  const file = { buckets, groups, schedules, accounts };
  link.href = URL.createObjectURL(new Blob([JSON.stringify(file, null, 1)], { type: "application/json" }));
  link.download = "beacon-buckets.json";
  link.click();
})();
