"use strict";

const byId = id => document.getElementById(id);
const query = byId("query");
const source = byId("source");
const category = byId("category");
const sort = byId("sort");
const items = byId("items");
const details = byId("details");
const compare = byId("compare");
const tray = byId("tray");
const selected = new Map();
const pageSize = 48;
let offset = 0;
let pending;
let timer;

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

const dates = new Intl.DateTimeFormat("en-US", {
  month: "short", day: "numeric", year: "numeric", timeZone: "UTC"
});

function date(item) {
  return dates.format(new Date(item.purchased));
}

function money(item, field = "total") {
  // Ledger amounts are decimal strings. Keep all digits, including fractional yen.
  const amount = String(item[field]).replace(/^(-?\d+)/, whole =>
    whole.replace(/\B(?=(\d{3})+(?!\d))/g, ","));
  return `${item.currency} ${amount}`;
}

function artwork(item) {
  const root = item.category?.split("/", 1)[0];
  switch (root) {
    case "Electronics": case "Digital": case "Tech Services": return "monitor";
    case "Food and Drink": return "cup";
    case "Books and Media": case "Education": case "Office and Stationery": return "book";
    case "Shoes": case "Clothing": case "Accessories": return "shirt";
    case "Household": case "Housing": case "Appliances": case "Home and Furniture": return "home";
    default: return "parcel";
  }
}

function picture(item) {
  const frame = element("span", null, "picture");
  frame.setAttribute("aria-hidden", "true");
  function fallback() {
    const icon = artwork(item);
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const use = document.createElementNS(svg.namespaceURI, "use");
    use.setAttribute("href", `#${icon}`);
    svg.append(use);
    frame.classList.add("illustration", icon);
    frame.replaceChildren(svg, element("span", item.category?.split("/").pop() || "No photo"));
  }
  if (item.photo) {
    const image = new Image();
    image.alt = "";
    image.loading = "lazy";
    image.onerror = fallback;
    image.src = `/api/photos/${encodeURIComponent(item.id)}`;
    frame.append(image);
  } else {
    fallback();
  }
  return frame;
}

function card(item) {
  const row = element("li");
  const open = element("button", null, "card");
  open.setAttribute("aria-haspopup", "dialog");
  open.onclick = () => showDetails(item);
  const meta = element("span", null, "meta");
  meta.append(element("span", item.source), element("span", date(item)));
  const title = element("span", item.english || item.title, "title");
  title.dir = "auto";
  const price = element("span", money(item), "price");
  if (item.quantity !== 1) price.append(element("span", `Qty ${item.quantity}`));
  open.append(picture(item), meta, title, price);
  const check = element("input");
  check.type = "checkbox";
  check.value = item.id;
  check.setAttribute("aria-label", `Select ${title.textContent} for merge`);
  check.onchange = () => toggle(item);
  row.append(open, check);
  return row;
}

function showDetails(item) {
  const name = element("h2", item.english || item.title);
  name.id = "name";
  name.dir = "auto";
  const info = byId("info");
  info.replaceChildren(picture(item), name);
  if (name.textContent !== item.title) info.append(element("p", item.title));
  const facts = element("dl");
  function fact(label, value) {
    if (value != null && value !== "") facts.append(element("dt", label), element("dd", value));
  }
  fact("Source", item.source);
  fact("Purchased", date(item));
  fact("Quantity", item.quantity);
  for (const key of ["total", "paid", "fee", "tax", "shipping", "discount"]) {
    if (item[key] != null) fact(key[0].toUpperCase() + key.slice(1), money(item, key));
  }
  fact("Seller", item.seller);
  fact("Order ID", item.order_id);
  fact("Status", item.status);
  fact("Delivered", item.delivered);
  fact("Maker", item.maker);
  fact("Model", item.model);
  fact("Category", item.category?.replaceAll("/", " / "));
  fact("Reference", item.reference);
  for (const line of item.also_seen) {
    fact("Also recorded as", `${line.title} · ${line.source} · ${line.reference}`);
  }
  info.append(facts);
  for (const [label, url] of [["View order", item.order_url], ["View email", item.email_url]]) {
    if (!URL.canParse(url)) continue;
    const target = new URL(url);
    if (target.protocol !== "https:" || target.username || target.password) continue;
    const link = element("a", `${label} ↗`);
    link.href = target.href;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    link.title = target.hostname;
    info.append(link);
  }
  const pick = byId("pick");
  pick.disabled = selected.size === 2 && !selected.has(item.id);
  pick.textContent = selected.has(item.id) ? "Remove from merge" :
    pick.disabled ? "Two items already selected" : "Select for merge";
  pick.onclick = () => {
    details.close();
    toggle(item);
  };
  details.showModal();
  details.scrollTop = 0;
}

function toggle(item) {
  if (selected.has(item.id)) selected.delete(item.id);
  else selected.set(item.id, item);
  setSelecting(true);
}

function updateChecks() {
  for (const check of items.querySelectorAll("input")) {
    check.checked = selected.has(check.value);
    check.disabled = selected.size === 2 && !check.checked;
  }
}

function setSelecting(active) {
  if (!active) selected.clear();
  tray.hidden = !active;
  items.classList.toggle("selecting", active);
  byId("start-label").textContent = active ? "Cancel selection" : "Merge duplicates";
  const [first, second] = selected.values();
  const mismatch = second && first.currency !== second.currency;
  byId("selection").textContent = mismatch
    ? `Cannot merge ${first.currency} and ${second.currency}. Select two entries in the same currency.`
    : ["Select two entries for the same purchase.",
      "Select one more entry. You can change the search.", "Two entries selected"][selected.size];
  const picks = byId("picks");
  picks.replaceChildren();
  for (const item of selected.values()) {
    const name = item.english || item.title;
    const remove = element("button");
    remove.append(element("span", `${item.source} · ${name}`), "×");
    remove.title = `Remove ${name} from selection`;
    remove.setAttribute("aria-label", remove.title);
    remove.onclick = () => toggle(item);
    picks.append(remove);
  }
  byId("review").disabled = selected.size !== 2 || mismatch;
  updateChecks();
}

byId("start").onclick = () => setSelecting(tray.hidden);
byId("cancel").onclick = () => setSelecting(false);
for (const button of document.querySelectorAll(".dismiss")) {
  button.onclick = () => button.closest("dialog").close();
}

const confirmMerge = byId("confirm");
const problem = byId("problem");
byId("review").onclick = () => {
  problem.textContent = "";
  confirmMerge.disabled = true;
  const choices = byId("choices");
  choices.replaceChildren();
  for (const item of selected.values()) {
    const choice = element("label");
    const radio = element("input");
    radio.type = "radio";
    radio.name = "keep";
    radio.value = item.id;
    radio.required = true;
    radio.onchange = () => { confirmMerge.disabled = false; };
    const summary = element("span");
    summary.append(element("strong", item.title));
    if (item.english && item.english !== item.title) summary.append(element("span", item.english));
    summary.append(element("span", `${item.source} · ${date(item)}`),
      element("span", item.order_id || item.reference),
      element("strong", `${money(item)} · Qty ${item.quantity}`));
    choice.append(radio, picture(item), summary);
    choices.append(choice);
  }
  compare.showModal();
  compare.scrollTop = 0;
};

function identity({ id, source, reference }) {
  return { id, source, reference };
}

byId("merge-form").onsubmit = async event => {
  event.preventDefault();
  const keep = selected.get(event.target.elements.keep.value);
  const duplicate = [...selected.values()].find(item => item !== keep);
  const controls = compare.querySelectorAll("button, input");
  controls.forEach(control => { control.disabled = true; });
  compare.oncancel = event => event.preventDefault();
  confirmMerge.textContent = "Merging…";
  problem.textContent = "";
  try {
    const response = await fetch("/api/merge", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ keep: identity(keep), duplicate: identity(duplicate) })
    });
    const result = await response.json();
    if (!response.ok || result.error) {
      problem.textContent = result.error || "Could not merge the purchases.";
      return;
    }
    compare.close();
    setSelecting(false);
    byId("notice").textContent = "Merged into one purchase. Both receipts are attached.";
    load(offset, true);
  } catch {
    problem.textContent = "Could not confirm the merge. Refresh the inventory before trying again.";
  } finally {
    controls.forEach(control => { control.disabled = false; });
    compare.oncancel = null;
    confirmMerge.textContent = "Confirm merge";
  }
};

function facets(select, values) {
  const current = select.value;
  if (current && !values.includes(current)) values.push(current);
  if (values.length === select.length - 1 && values.every((v, i) => select.options[i + 1].value === v)) return;
  select.length = 1;
  for (const value of values) select.add(new Option(value, value));
  select.value = current;
}

async function load(start = 0, moveToTop = false) {
  clearTimeout(timer);
  pending?.abort();
  const request = new AbortController();
  pending = request;
  const q = query.value.trim();
  const filtered = Boolean(q || source.value || category.value);
  byId("reset").hidden = !filtered;
  const params = new URLSearchParams({ q, source: source.value, category: category.value,
    offset: start, sort: sort.value });
  byId("count").textContent = "Loading purchases…";
  byId("pages").hidden = true;
  byId("empty").hidden = true;
  items.setAttribute("aria-busy", "true");
  if (moveToTop) {
    window.scrollTo(0, 0);
    query.focus({ preventScroll: true });
  }
  try {
    const response = await fetch(`/api/items?${params}`, { signal: request.signal });
    const data = await response.json();
    if (request.signal.aborted) return;
    if (!response.ok) throw new Error(data.error || "Try again in a moment.");
    const { total, sources, categories } = data;
    if (start && start >= total) return load(Math.max(0, Math.ceil(total / pageSize) - 1) * pageSize);
    offset = start;
    facets(source, sources);
    facets(category, categories);
    items.replaceChildren(...data.items.map(card));
    if (!tray.hidden) updateChecks();
    const end = start + data.items.length;
    const range = total > pageSize ? `${start + 1}–${end} of ` : "";
    byId("count").textContent = `${range}${total.toLocaleString()} ${total === 1 ? "item" : "items"}`;
    byId("pages").hidden = total <= pageSize;
    byId("previous").disabled = start === 0;
    byId("next").disabled = end >= total;
    byId("page").textContent = `Page ${1 + start / pageSize} of ${Math.ceil(total / pageSize)}`;
    if (!total) {
      byId("empty").hidden = false;
      byId("retry").hidden = true;
      byId("message").textContent = filtered ? "No matching purchases" : "No purchases yet";
      byId("hint").textContent = filtered ? "Try a different search or clear the filters." :
        "Sync a store or scan your mail, then refresh this page.";
    }
  } catch (error) {
    if (request.signal.aborted) return;
    items.replaceChildren();
    byId("count").textContent = "";
    byId("empty").hidden = false;
    byId("message").textContent = "Could not load purchases";
    byId("hint").textContent = error.message;
    byId("retry").hidden = false;
    byId("retry").onclick = () => load(start);
  } finally {
    if (pending === request) items.removeAttribute("aria-busy");
  }
}

function refresh() {
  byId("notice").textContent = "";
  load();
}

byId("filters").onsubmit = event => {
  event.preventDefault();
  refresh();
};
query.oninput = event => {
  clearTimeout(timer);
  if (!event.isComposing) timer = setTimeout(refresh, 220);
};
for (const select of [source, category, sort]) select.onchange = refresh;
byId("reset").onclick = () => {
  query.value = source.value = category.value = "";
  query.focus();
  refresh();
};
byId("previous").onclick = () => load(offset - pageSize, true);
byId("next").onclick = () => load(offset + pageSize, true);
for (const view of ["grid", "list"]) {
  byId(view).onclick = () => {
    items.classList.toggle("list", view === "list");
    byId("grid").setAttribute("aria-pressed", view === "grid");
    byId("list").setAttribute("aria-pressed", view === "list");
  };
}

function size(bytes) {
  return bytes < 1048576 ? `${Math.round(bytes / 1024)} KiB` : `${(bytes / 1048576).toFixed(1)} MiB`;
}

function panel(title, ...content) {
  const section = element("section", null, "panel");
  section.append(element("h2", title), ...content);
  return section;
}

// Each row is [name, value, label]. Bars are relative to the largest value.
function bars(rows) {
  const list = element("ul", null, "bars");
  const largest = Math.max(1, ...rows.map(([, value]) => value));
  for (const [name, value, label] of rows) {
    const row = element("li");
    const track = element("span", null, "track");
    const bar = element("span");
    bar.style.width = `${value / largest * 100}%`;
    track.append(bar);
    row.append(element("span", name), track, element("strong", label));
    list.append(row);
  }
  return list;
}

function shopTable(shops) {
  const table = element("table");
  const head = element("tr");
  for (const label of ["Shop", "Purchases", "Photos", "First", "Latest", "Last sync"]) {
    const cell = element("th", label);
    cell.scope = "col";
    head.append(cell);
  }
  table.createTHead().append(head);
  const body = table.createTBody();
  for (const shop of shops) {
    const row = body.insertRow();
    const name = element("th");
    name.scope = "row";
    if (shop.purchases) {
      const open = element("a", shop.source);
      open.href = "#inventory";
      open.title = `Show purchases from ${shop.source}`;
      open.onclick = () => {
        facets(source, [...new Set([...Array.from(source.options).slice(1).map(o => o.value), shop.source])]);
        query.value = category.value = "";
        source.value = shop.source;
        refresh();
      };
      name.append(open);
    } else {
      name.textContent = shop.source;
    }
    row.append(name);
    for (const value of [shop.purchases.toLocaleString(), shop.photos.toLocaleString(),
      ...[shop.first, shop.last, shop.synced].map(day => day ? date({ purchased: day }) : "–")]) {
      row.append(element("td", value));
    }
  }
  const scroll = element("div", null, "scroll");
  scroll.append(table);
  return scroll;
}

async function loadStats() {
  const status = byId("stats-status");
  status.textContent = "Loading statistics…";
  try {
    const response = await fetch("/api/stats");
    const data = await response.json();
    if (!response.ok) throw new Error(data.error);
    const tiles = element("dl", null, "tiles");
    const share = n => data.purchases ? ` (${Math.floor(n / data.purchases * 100)}%)` : "";
    for (const [label, value] of [
      ["Purchases", data.purchases.toLocaleString()],
      ["Database size", size(data.bytes)],
      ["With a photo", data.photos.toLocaleString() + share(data.photos)],
      ["With an English name", data.named.toLocaleString() + share(data.named)]
    ]) {
      const tile = element("div");
      tile.append(element("dt", label), element("dd", value));
      tiles.append(tile);
    }
    const counts = rows => bars(rows.map(({ name, purchases }) => [name, purchases, purchases.toLocaleString()]));
    const columns = element("div", null, "columns");
    columns.append(panel("Purchases by year", counts(data.years)),
      panel("Purchases by category", counts(data.categories)),
      panel("Database size", bars(data.storage.map(({ name, bytes }) => [name, bytes, size(bytes)]))));
    byId("report").replaceChildren(tiles, panel("Shops", shopTable(data.shops)), columns);
    status.textContent = "";
  } catch (error) {
    byId("report").replaceChildren();
    status.textContent = `Could not load statistics. ${error.message}`;
  }
}

function showView() {
  const stats = location.hash === "#statistics";
  byId("stats").hidden = !stats;
  byId("browse").hidden = byId("start").hidden = stats;
  for (const tab of byId("tabs").children) {
    if ((tab.hash === "#statistics") === stats) tab.setAttribute("aria-current", "page");
    else tab.removeAttribute("aria-current");
  }
  document.title = `${stats ? "Statistics" : "Inventory"} · Purchases`;
  window.scrollTo(0, 0);
  if (stats) {
    setSelecting(false);
    loadStats();
  }
}
window.onhashchange = showView;
showView();
load();
