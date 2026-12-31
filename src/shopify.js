async function shopify({page, start, visit, emit, since, progress}) {
  const MONTHS = ['january','february','march','april','may','june','july','august','september','october','november','december'];
  const CURRENCIES = new Set(typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('currency') : []);
  const pad = n => String(n).padStart(2, '0');
  const ymd = (y, m, d) => {
    const t = new Date(Date.UTC(y, m - 1, d));
    return t.getUTCFullYear() === y && t.getUTCMonth() === m - 1 && t.getUTCDate() === d ? `${y}-${pad(m)}-${pad(d)}` : null;
  };
  const month = word => {
    const w = word.toLowerCase().replace(/\.$/, '');
    const i = w.length >= 3 ? MONTHS.findIndex(m => m.startsWith(w) || (w === 'sept' && m === 'september')) : -1;
    return i < 0 ? null : i + 1;
  };
  // Dates as rendered by Shopify: ISO timestamps, numeric Y-M-D, or English month names.
  function day(text) {
    if (!text) return null;
    const s = String(text).replace(/\s+/g, ' ').trim();
    let m = s.match(/(\d{4})\s*[-/.年]\s*(\d{1,2})\s*[-/.月]\s*(\d{1,2})/);
    if (m) return ymd(+m[1], +m[2], +m[3]);
    m = s.match(/\b([A-Za-z]{3,}\.?)\s+(\d{1,2})(?:st|nd|rd|th)?,?\s+(\d{4})\b/);
    if (m && month(m[1])) return ymd(+m[3], month(m[1]), +m[2]);
    m = s.match(/\b(\d{1,2})(?:st|nd|rd|th)?\.?\s+([A-Za-z]{3,}\.?),?\s+(\d{4})\b/);
    if (m && month(m[2])) return ymd(+m[3], month(m[2]), +m[1]);
    return null;
  }

  // Decimal strings without floating point.
  const scaleOf = v => (v.split('.')[1] || '').length;
  const big = (v, s) => {
    const [i, f = ''] = v.replace(/^-/, '').split('.');
    const b = BigInt(i + f.padEnd(s, '0'));
    return v.startsWith('-') ? -b : b;
  };
  const unbig = (b, s) => {
    const neg = b < 0n, t = (neg ? -b : b).toString().padStart(s + 1, '0');
    return (neg ? '-' : '') + (s ? `${t.slice(0, -s)}.${t.slice(-s)}` : t);
  };
  const add = (a, b) => { const s = Math.max(scaleOf(a), scaleOf(b)); return unbig(big(a, s) + big(b, s), s); };
  const sub = (a, b) => { const s = Math.max(scaleOf(a), scaleOf(b)); return unbig(big(a, s) - big(b, s), s); };
  const times = (a, n) => unbig(big(a, scaleOf(a)) * BigInt(n), scaleOf(a));
  const zero = v => /^-?0*(\.0*)?$/.test(v);
  const abs = v => v.replace(/^-/, '');
  const sum = values => values.reduce((a, b) => add(a, b), '0');

  // Strict API decimals ("12.5").
  function num(value) {
    const v = value == null ? '' : String(value).trim();
    return /^-?\d+(\.\d+)?$/.test(v) ? v : null;
  }
  // Localized storefront money text ("$1,234.56 USD", "1.234,56 €", "¥1,200", "-$5.00").
  function money(text) {
    if (text == null) return null;
    const t = String(text).replace(/[\s\u00a0\u202f'’]/g, '');
    const m = t.match(/\d(?:[\d.,]*\d)?/);
    if (!m) return null;
    const neg = /[-−–(]/.test(t.slice(0, m.index));
    const raw = m[0];
    const last = Math.max(raw.lastIndexOf('.'), raw.lastIndexOf(','));
    let int = raw, frac = '';
    if (last >= 0) {
      const sep = raw[last], tail = raw.slice(last + 1);
      const decimal = raw.includes('.') && raw.includes(',') || raw.split(sep).length === 2 && tail.length !== 3;
      if (decimal) { int = raw.slice(0, last); frac = tail; }
      int = int.replace(/[.,]/g, '');
    }
    return (neg ? '-' : '') + BigInt(int).toString() + (frac ? `.${frac}` : '');
  }
  const photoUrl = (src, base) => {
    const url = typeof src === 'string' && src.trim() && URL.canParse(src, base) ? new URL(src, base) : null;
    return url && url.protocol === 'https:' ? url.href : undefined;
  };
  const iso = text => {
    for (const code of String(text || '').match(/\b[A-Z]{3}\b/g) || []) if (CURRENCIES.has(code)) return code;
    return null;
  };

  // Client-side updates (load more, SPA routing) do not reset Playwright's networkidle; track requests directly.
  let activity = 0, inflight = 0;
  const onRequest = () => { activity++; inflight++; };
  const onDone = () => { activity++; inflight = Math.max(0, inflight - 1); };
  async function idle() {
    await page.waitForLoadState('load', {timeout: 15000}).catch(() => {});
    const deadline = Date.now() + 15000;
    for (let seen = -1; (seen !== activity || inflight) && Date.now() < deadline;) {
      seen = activity;
      await page.waitForTimeout(500);
    }
    await Promise.all([...pending]);
  }

  // New customer accounts render client-side from Customer Account API data; capture it as it arrives.
  const payloads = [], pending = new Set();
  const onResponse = response => {
    let host;
    try { host = new URL(response.url()).hostname; } catch { return; }
    if (host !== new URL(page.url()).hostname || !/json/i.test(response.headers()['content-type'] || '')) return;
    const job = response.json().then(v => { payloads.push(v); }, () => {}).finally(() => pending.delete(job));
    pending.add(job);
  };
  page.on('response', onResponse);
  page.on('request', onRequest);
  page.on('requestfinished', onDone);
  page.on('requestfailed', onDone);
  try {
    await visit(page.url());
    await idle();

    const orders = new Map();
    let pageInfo = null, connection = false;
    const nodes = c => Array.isArray(c) ? c : c?.nodes ?? c?.edges?.map(e => e?.node).filter(Boolean) ?? [];
    const complete = c => c && !c.pageInfo?.hasNextPage;
    function merge(o) {
      const into = orders.get(o.id) || {};
      for (const [k, v] of Object.entries(o)) {
        if (v == null) continue;
        if (k === 'lineItems' || k === 'fulfillments') {
          const old = into[k];
          if (!old || complete(v) && !complete(old) || complete(v) === complete(old) && nodes(v).length >= nodes(old).length) into[k] = v;
        } else into[k] = v;
      }
      orders.set(o.id, into);
    }
    function walk(value, seen = new Set()) {
      if (!value || typeof value !== 'object' || seen.has(value)) return;
      seen.add(value);
      const o = value.orders;
      if (o && typeof o === 'object' && (Array.isArray(o.nodes) || Array.isArray(o.edges))) {
        connection = true;
        if (o.pageInfo) pageInfo = o.pageInfo;
      }
      if (typeof value.id === 'string' && /^gid:\/\/shopify\/Order\/\d+$/.test(value.id)) merge(value);
      for (const k in value) walk(value[k], seen);
    }
    async function absorb() {
      await Promise.all([...pending]);
      for (const p of payloads.splice(0)) walk(p);
      walk(await page.evaluate(() => {
        const out = [];
        for (const k of ['__remixContext', '__reactRouterContext', '__NEXT_DATA__']) {
          try { if (window[k]) out.push(JSON.parse(JSON.stringify(window[k].state?.loaderData ?? window[k]))); } catch {}
        }
        for (const s of document.querySelectorAll('script[type="application/json"]')) {
          try { out.push(JSON.parse(s.textContent)); } catch {}
        }
        return out;
      }));
    }
    await absorb();

    // A new-accounts profile page links to its order list; follow it once.
    if (!connection && !orders.size) {
      const list = await page.evaluate(() => [...document.querySelectorAll('a[href]')]
        .map(a => new URL(a.getAttribute('href'), location.href)).find(u => u.origin === location.origin && /\/account\/orders\/?$|^\/orders\/?$/.test(u.pathname) && u.href !== location.href)?.href);
      if (list && !await page.locator('a[href*="/account/orders/"]').count()) {
        await visit(list);
        await idle();
        await absorb();
      }
    }

    if (connection || orders.size) await modern();
    else await classic();

    async function modern() {
      const placed = o => day(o.processedAt || o.createdAt);
      for (;;) {
        progress.list({found: orders.size});
        if (since && [...orders.values()].some(o => (placed(o) || '9999') < since)) break;
        if (!pageInfo?.hasNextPage) break;
        const before = orders.size;
        const more = page.getByRole('button', {name: /load more|show more|more orders|next/i})
          .or(page.getByRole('link', {name: /load more|show more|more orders|next/i})).first();
        if (await more.isVisible().catch(() => false)) await more.click();
        else if (await page.locator('a[rel=next][href]').count()) await visit(await page.locator('a[rel=next][href]').first().getAttribute('href'));
        else await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
        await idle();
        await absorb();
        if (orders.size === before) throw Error('Cannot load all Shopify orders');
      }

      const here = new URL(page.url());
      const base = here.origin + (here.pathname.match(/^(.*?\/account)(?:\/|$)/)?.[1] ?? '');
      const links = new Map(await page.evaluate(() => [...document.querySelectorAll('a[href*="/orders/"]')]
        .map(a => new URL(a.getAttribute('href'), location.href))
        .map(u => [u.pathname.match(/\/orders\/(\d+)\/?$/)?.[1], u.href]).filter(([id]) => id)));
      const lineOk = li => li && (li.name || li.title) && Number.isInteger(li.quantity) && (li.totalPrice || li.currentTotalPrice || li.price);
      const ready = o => o.name && placed(o) && complete(o.lineItems) && nodes(o.lineItems).length && nodes(o.lineItems).every(lineOk);

      const wanted = [...orders.keys()].filter(id => !(since && (placed(orders.get(id)) || '9999') < since));
      progress.list({found: wanted.length, total: wanted.length});
      for (const id of wanted) {
        let order = orders.get(id);
        const date = placed(order);
        if (!date) throw Error('Shopify order without date');
        if (!progress.begin(id, date)) continue;
        const n = id.split('/').pop();
        const detailsUrl = links.get(n) || `${base}/orders/${n}`;
        if (!ready(order)) {
          await visit(detailsUrl);
          await idle();
          await absorb();
          order = orders.get(id);
          if (!ready(order)) throw Error('Incomplete Shopify order');
        }
        const lines = nodes(order.lineItems);
        const delivered = new Map();
        let everything = null;
        const shipments = nodes(order.fulfillments);
        for (const f of shipments) {
          const when = nodes(f.events).filter(e => e?.status === 'DELIVERED').map(e => day(e.happenedAt)).filter(Boolean).sort().pop()
            ?? (f.latestShipmentStatus === 'DELIVERED' || f.status === 'DELIVERED' ? day(f.updatedAt) : null);
          if (!when) continue;
          const items = nodes(f.fulfillmentLineItems);
          if (items.length) for (const it of items) { if (it?.lineItem?.id) delivered.set(it.lineItem.id, when); }
          else if (shipments.length === 1) everything = when;
        }
        const counts = new Map();
        for (const li of lines) {
          const quantity = li.quantity;
          if (!(quantity > 0)) throw Error('Invalid Shopify quantity');
          const gross = num(li.totalPrice?.amount) ?? num(li.currentTotalPrice?.amount) ?? (num(li.price?.amount) && times(num(li.price.amount), quantity));
          const cut = num(li.totalDiscount?.amount) ?? (Array.isArray(li.discountAllocations) && li.discountAllocations.length
            ? sum(li.discountAllocations.map(d => num(d?.allocatedAmount?.amount) ?? '0')) : null);
          const currency = li.totalPrice?.currencyCode || li.currentTotalPrice?.currencyCode || li.price?.currencyCode || order.currencyCode || order.totalPrice?.currencyCode;
          if (!gross || !currency) throw Error('Incomplete Shopify line');
          const product = (li.name || li.title).trim();
          const variant = li.variantTitle && li.variantTitle !== 'Default Title' && !product.includes(li.variantTitle) ? ` - ${li.variantTitle}` : '';
          const when = delivered.get(li.id) ?? everything;
          const line = {
            reference: reference(order.name, li.variantId?.split('/').pop(), counts),
            title: product + variant,
            purchased: date,
            currency,
            total: cut && !zero(cut) ? sub(gross, abs(cut)) : gross,
            quantity,
            order_id: order.name,
          };
          if (cut && !zero(cut)) line.discount = abs(cut);
          const photo = photoUrl(li.image?.url ?? li.variant?.image?.url, detailsUrl);
          if (photo) line.photo_url = photo;
          if (lines.length === 1) {
            if (num(order.totalTax?.amount)) line.tax = num(order.totalTax.amount);
            if (num(order.totalShipping?.amount)) line.shipping = num(order.totalShipping.amount);
          }
          const status = order.cancelledAt ? 'cancelled' : /REFUNDED/.test(order.financialStatus || '') ? 'refunded'
            : when ? 'delivered' : order.fulfillmentStatus ? String(order.fulfillmentStatus).toLowerCase() : null;
          if (status) line.status = status;
          if (when) line.delivered = when;
          await emit(line, detailsUrl);
        }
        progress.end();
      }
    }

    async function classic() {
      const readList = () => page.evaluate(() => {
        const clean = s => (s || '').replace(/\s+/g, ' ').trim();
        const seen = new Set(), orders = [];
        for (const a of document.querySelectorAll('a[href*="/account/orders/"]')) {
          const u = new URL(a.getAttribute('href'), location.href);
          if (u.origin !== location.origin || !/\/account\/orders\/[^/]+\/?$/.test(u.pathname) || seen.has(u.pathname)) continue;
          seen.add(u.pathname);
          const row = a.closest('tr, li, [role=row]');
          const cell = re => {
            const c = row && [...row.querySelectorAll('td, th, [data-label]')]
              .find(c => re.test(`${c.getAttribute('headers') || ''} ${c.getAttribute('data-label') || ''} ${c.className}`));
            return c ? clean(c.textContent) : '';
          };
          orders.push({href: u.href, name: clean(a.textContent), time: row?.querySelector('time[datetime]')?.getAttribute('datetime') || '',
            date: cell(/date/i), payment: cell(/payment|financial/i), fulfillment: cell(/fulfil/i)});
        }
        const current = +(new URL(location.href).searchParams.get('page') || 1);
        const next = [...document.querySelectorAll('link[rel=next][href], a[href]')]
          .map(a => new URL(a.getAttribute('href'), location.href))
          .find(u => u.origin === location.origin && u.pathname === location.pathname && +u.searchParams.get('page') === current + 1);
        const customer = !!document.querySelector('a[href*="/account/logout"], a[href*="/account/addresses"], form[action*="/account/addresses"]');
        return {orders, next: next?.href || null, customer};
      });
      const readOrder = () => page.evaluate(() => {
        const clean = s => (s || '').replace(/\s+/g, ' ').trim();
        const kind = s => /sku/i.test(s) ? 'sku' : /product|item|title/i.test(s) ? 'product' : /quantity|qty/i.test(s) ? 'quantity'
          : /total/i.test(s) ? 'total' : /price/i.test(s) ? 'price' : null;
        const root = document.querySelector('main') || document.body;
        for (const table of root.querySelectorAll('table')) {
          const heads = [...table.querySelectorAll('thead tr')].pop();
          const names = heads ? [...heads.cells].map(c => `${c.id} ${clean(c.textContent)}`) : [];
          const lines = [], foot = [];
          for (const row of table.querySelectorAll('tr')) {
            if (row.closest('thead')) continue;
            const cols = {};
            [...row.cells].forEach((c, i) => {
              const k = kind((c.getAttribute('headers') || '').split(/\s+/).filter(t => /^Column/i.test(t)).join(' '))
                || kind(c.getAttribute('data-label') || '') || (!row.closest('tfoot') && kind(names[i] || ''));
              if (k && !cols[k]) cols[k] = c;
            });
            if (!row.closest('tfoot') && cols.product && (cols.quantity || cols.total)) {
              const product = cols.product;
              const link = product.querySelector('a[href]');
              const title = clean(link?.textContent) || clean(product.querySelector('*')?.textContent) || clean(product.textContent.split('\n').find(t => t.trim()));
              const plain = c => {
                if (!c) return {final: '', struck: ''};
                const copy = c.cloneNode(true);
                const struck = [...copy.querySelectorAll('s, del')].map(e => clean(e.textContent)).join(' ');
                copy.querySelectorAll('s, del, .visually-hidden').forEach(e => e.remove());
                const parts = [...copy.querySelectorAll('dd, .price, .money')].map(e => clean(e.textContent)).filter(t => /\d/.test(t));
                return {final: parts.pop() || clean(copy.textContent), struck};
              };
              const image = product.querySelector('img') || row.querySelector('img');
              lines.push({ids: [row.id, ...[...row.cells].map(c => `${c.id} ${c.getAttribute('headers') || ''}`)].join(' '),
                href: link?.getAttribute('href') || '', title, sku: clean(cols.sku?.textContent),
                photo: image ? image.currentSrc || image.src : '',
                quantity: clean(cols.quantity?.textContent), price: plain(cols.price), total: plain(cols.total)});
            } else if (row.cells.length >= 2) {
              const first = row.cells[0], last = row.cells[row.cells.length - 1];
              foot.push({key: `${first.id} ${last.getAttribute('headers') || ''} ${last.getAttribute('data-label') || ''} ${row.className} ${clean(first.textContent)}`,
                value: clean(last.textContent)});
            }
          }
          if (!lines.length) continue;
          const text = clean(root.innerText);
          const placed = [...root.querySelectorAll('p, h1, h2, h3, span, div')].map(e => clean(e.textContent)).find(t => /placed|order date|date/i.test(t) && t.length < 120) || '';
          return {
            lines, foot, placed,
            time: root.querySelector('time[datetime]')?.getAttribute('datetime') || '',
            heading: clean([...root.querySelectorAll('h1, h2')].map(h => h.textContent).find(t => /#|order/i.test(t))),
            cancelled: /\border cancell?ed\b|\bcancell?ed on\b/i.test(text),
            payment: text.match(/payment status:?\s*(\S+)/i)?.[1] || '',
            fulfillment: text.match(/fulfill?ment status:?\s*(\S+)/i)?.[1] || '',
            currency: window.Shopify?.currency?.active || '',
          };
        }
        return null;
      });

      let list = await readList();
      if (!list.orders.length) {
        if (list.customer) return;
        throw Error('Unknown Shopify account layout');
      }
      const pages = new Set([page.url()]);
      let listed = 0;
      outer: for (;;) {
        const dated = list.orders.map(entry => day(entry.time) || day(entry.date));
        const cut = dated.findIndex(date => since && date && date < since);
        listed += cut < 0 ? dated.length : cut;
        progress.list({found: listed, total: cut < 0 && list.next ? null : listed});
        for (const [index, entry] of list.orders.entries()) {
          const hinted = dated[index];
          if (since && hinted && hinted < since) break outer;
          if (!progress.begin(entry.href, hinted)) continue;
          await visit(entry.href);
          const order = await readOrder();
          if (!order) throw Error('Unknown Shopify order layout');
          const date = day(order.time) || day(order.placed) || hinted;
          if (!date) throw Error('Shopify order without date');
          if (since && date < since) break outer;
          const name = entry.name.match(/\S*\d\S*/)?.[0] || order.heading.match(/#\s*\S+/)?.[0]?.replace(/\s/g, '') || order.heading.match(/order\s+(\S+)/i)?.[1];
          if (!name) throw Error('Shopify order without number');
          const totalRow = order.foot.find(f => /total/i.test(f.key) && !/subtotal/i.test(f.key));
          const currency = iso(totalRow?.value) || (CURRENCIES.has(order.currency) ? order.currency : null);
          if (!currency) throw Error('Shopify order without currency');
          const footer = re => order.foot.filter(f => re.test(f.key)).map(f => money(f.value)).filter(Boolean);
          const payment = entry.payment || order.payment, fulfillment = entry.fulfillment || order.fulfillment;
          const status = order.cancelled ? 'cancelled' : /refund/i.test(payment) ? 'refunded' : fulfillment ? fulfillment.toLowerCase() : null;
          const counts = new Map();
          for (const row of order.lines) {
            const quantity = /^\D*(\d+)\D*$/.test(row.quantity) ? +row.quantity.match(/\d+/)[0] : NaN;
            if (!row.title || !(quantity > 0)) throw Error('Incomplete Shopify line');
            const final = money(row.total.final) ?? (money(row.price.final) && times(money(row.price.final), quantity));
            if (!final) throw Error('Incomplete Shopify line');
            const regular = money(row.total.struck) ?? (money(row.price.struck) && times(money(row.price.struck), quantity));
            const variant = row.ids.match(/(\d+):[0-9a-f]{6,}/i)?.[1] || row.href.match(/[?&]variant=(\d+)/)?.[1];
            const line = {reference: reference(name, variant, counts), title: row.title, purchased: date, currency, total: final, quantity, order_id: name};
            const photo = photoUrl(row.photo, entry.href);
            if (photo) line.photo_url = photo;
            const discounts = [];
            if (regular && !zero(sub(regular, final))) discounts.push(abs(sub(regular, final)));
            if (order.lines.length === 1) {
              const tax = footer(/tax|vat|gst/i), shipping = footer(/shipping/i);
              if (tax.length) line.tax = sum(tax);
              if (shipping.length) line.shipping = sum(shipping);
              discounts.push(...footer(/discount/i).map(abs));
            }
            if (discounts.length) line.discount = sum(discounts);
            if (status) line.status = status;
            await emit(line, entry.href);
          }
          progress.end();
        }
        if (!list.next || pages.has(list.next)) break;
        pages.add(list.next);
        await visit(list.next);
        list = await readList();
        if (!list.orders.length) throw Error('Empty Shopify order page');
      }
    }

    // Order name plus variant id is stable across classic and new customer accounts.
    function reference(name, variant, counts) {
      const key = `${name}:${variant || 'custom'}`;
      const n = (counts.get(key) || 0) + 1;
      counts.set(key, n);
      return n === 1 ? key : `${key}:${n}`;
    }
  } finally {
    page.off('response', onResponse);
    page.off('request', onRequest);
    page.off('requestfinished', onDone);
    page.off('requestfailed', onDone);
  }
}

// Runs in the page. Storefront themes and hosted accounts differ, so accept anything only a customer sees.
shopify.signedIn = () => /\/account(?:\/(?:orders|profile))?\/?$/.test(location.pathname)
  && !!document.querySelector('a[href*="/account/orders/"], a[href*="/account/logout"], form[action*="/account/logout"], a[href*="/account/addresses"], a[href*="/account/profile"]');
