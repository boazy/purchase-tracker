async function mercari({page, start, visit, emit, since, progress}) {
  // Everything inside `dom` runs in the page; it must not use closure variables.
  // Mercari renders with web components, so every query and text walk crosses open shadow roots.
  function dom(task, arg) {
    const kids = n => n.shadowRoot ? [...n.shadowRoot.childNodes]
      : n.localName === 'slot' && n.assignedNodes().length ? n.assignedNodes() : [...n.childNodes];
    const all = (root, test, out = []) => {
      for (const k of kids(root)) if (k.nodeType === 1) { if (test(k)) out.push(k); all(k, test, out); }
      return out;
    };
    const shown = el => el.getClientRects().length > 0;
    const text = root => {
      const out = [];
      let cur = '';
      const flush = () => { const t = cur.replace(/\s+/g, ' ').trim(); if (t) out.push(t); cur = ''; };
      const walk = n => {
        if (n.nodeType === 3) { cur += n.data; return; }
        if (n.nodeType !== 1 || /^(script|style|template|noscript|svg)$/.test(n.localName)) return;
        const style = getComputedStyle(n);
        if (style.display === 'none' || style.visibility === 'hidden') return;
        const block = n.localName === 'br' || !/^(inline|contents)/.test(style.display);
        if (block) flush();
        for (const k of kids(n)) walk(k);
        if (block) flush();
      };
      walk(root);
      flush();
      // Prices put the yen sign and the number in separate boxes.
      for (let i = out.length - 2; i >= 0; i--) {
        if (/^[-−－–]?\s*[¥￥]$/.test(out[i]) && /^[\d,]+$/.test(out[i + 1])) out.splice(i, 2, out[i] + out[i + 1]);
      }
      return out;
    };
    // The first HTTPS image inside a link or row, which on Mercari is the item's thumbnail.
    const photo = root => {
      const img = all(root, el => el.localName === 'img' && /^https:/.test(el.currentSrc || el.src))[0];
      return img && (img.currentSrc || img.src);
    };
    const links = () => {
      const pattern = new RegExp(arg);
      const seen = new Map();
      for (const a of all(document, el => el.localName === 'a' && el.href)) {
        const u = new URL(a.href, location.href);
        if (u.hostname !== location.hostname || !pattern.test(u.pathname)) continue;
        const url = u.origin + u.pathname;
        if (!seen.has(url)) seen.set(url, {url, lines: text(a)});
      }
      return [...seen.values()];
    };
    switch (task) {
      case 'links': return links();
      case 'count': return links().length;
      case 'busy': return all(document, el => shown(el) && (el.getAttribute('aria-busy') === 'true'
        || el.getAttribute('role') === 'progressbar'
        || /loading|spinner|skeleton/i.test(`${el.localName} ${el.getAttribute('class') || ''} ${el.getAttribute('data-testid') || ''}`))).length > 0;
      case 'broken': return text(document.body).find(line => /読み込みに失敗しました/.test(line)) ?? null;
      case 'empty': return /(?:商品|取引|購入履歴)(?:は|が)(?:まだ)?ありません/.test(text(document.body).join('\n'));
      case 'scroll': {
        for (const el of all(document, el => el.scrollHeight > el.clientHeight && /auto|scroll/.test(getComputedStyle(el).overflowY))) el.scrollTop = el.scrollHeight;
        const found = links();
        if (found.length) all(document, el => el.localName === 'a' && el.href && new URL(el.href).pathname === new URL(found.at(-1).url).pathname)[0]?.scrollIntoView({block: 'end'});
        window.scrollTo(0, document.documentElement.scrollHeight);
        return;
      }
      case 'detail': {
        // Mercari Shops orders can hold several products; C2C transactions always hold exactly one item.
        const products = new Map();
        const productId = a => /^\/shops\/product\/([A-Za-z0-9_-]+)\/?$/.exec(new URL(a.href, location.href).pathname)?.[1];
        const items = new Map();
        const photos = {};
        for (const a of all(document, el => el.localName === 'a' && el.href)) {
          const item = /^\/item\/([A-Za-z0-9_-]+)\/?$/.exec(new URL(a.href, location.href).pathname)?.[1];
          if (item && !items.has(item)) items.set(item, text(a));
          if (item && !photos[`item:${item}`]) photos[`item:${item}`] = photo(a);
          const id = productId(a);
          // A product's row can widen to most of the page, so only its own links hold its image.
          if (id && !photos[`product:${id}`]) photos[`product:${id}`] = photo(a);
          if (!id || products.has(id)) continue;
          // Widen to the product's row: the largest ancestor that links to no other product.
          let row = a;
          for (let up = row.parentElement; up && up !== document.body; up = up.parentElement) {
            if (all(up, el => el.localName === 'a' && el.href && productId(el) && productId(el) !== id).length) break;
            row = up;
          }
          products.set(id, text(row));
        }
        return {lines: text(document.body), items: [...items], products: [...products], photos};
      }
    }
    throw Error(`unknown task ${task}`);
  }
  const run = (task, arg = null) => page.evaluate(`(${dom})(${JSON.stringify(task)},${JSON.stringify(arg)})`);

  const HOST = 'jp.mercari.com';
  const LINK = '^/(?:shops/)?transaction/[A-Za-z0-9_-]+/?$';
  const fail = message => { throw Error(`Mercari: ${message}`); };
  const onList = () => {
    const u = new URL(page.url());
    return u.protocol === 'https:' && u.hostname === HOST && /^\/mypage\/purchases(?:\/|$)/.test(u.pathname);
  };
  if (!onList()) fail(`expected purchase history at https://${HOST}/mypage/purchases, got ${new URL(page.url()).origin}${new URL(page.url()).pathname}`);

  const DATE = /(\d{4})\s*[年/.-]\s*(\d{1,2})\s*[月/.-]\s*(\d{1,2})/;
  const isoDate = s => {
    const m = DATE.exec(s || '');
    if (!m) return;
    const [y, mo, d] = [+m[1], +m[2], +m[3]];
    const check = new Date(Date.UTC(y, mo - 1, d));
    if (check.getUTCMonth() !== mo - 1 || check.getUTCDate() !== d) return;
    return `${m[1]}-${String(mo).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
  };
  const YEN = /(?:([-−－–])\s*)?[¥￥]\s*(\d{1,3}(?:,\d{3})+|\d+)|(?:([-−－–])\s*)?(\d{1,3}(?:,\d{3})+|\d+)\s*円/;
  const yen = s => {
    const m = YEN.exec(s || '');
    return m ? Number((m[2] ?? m[4]).replace(/,/g, '')) : undefined;
  };
  // Finds `label value` on one line, or a label line followed by its value line.
  const locate = (lines, label) => {
    const re = new RegExp(`^(?:${label})(?=$|[\\s:：¥￥\\d(（-])\\s*[:：]?\\s*(.*)$`);
    for (let i = 0; i < lines.length; i++) {
      const m = re.exec(lines[i]);
      if (m) return {rest: m[1], next: lines[i + 1] || ''};
    }
  };
  const field = (lines, label) => {
    const at = locate(lines, label);
    return at && (at.rest || at.next);
  };
  const amount = (lines, label) => {
    const at = locate(lines, label);
    if (!at) return;
    if (at.rest) return yen(at.rest);
    if (/^[-−－–]?\s*[¥￥\d]/.test(at.next)) return yen(at.next);
  };
  const STATUS = [
    [/キャンセル/, 'cancelled'],
    [/取引完了|取引が完了/, 'completed'],
    [/受取評価|受け取り評価|評価してください|評価待ち|到着を確認/, 'shipped'],
    [/発送済み|発送されました|発送しました|配送中/, 'shipped'],
    [/発送待ち|発送をお待ち|発送してください/, 'awaiting shipment'],
    [/支払い待ち|お支払いをお待ち|支払いをしてください|お支払いください/, 'awaiting payment'],
  ];
  const statusOf = lines => {
    for (const line of lines) for (const [re, status] of STATUS) if (re.test(line)) return status;
  };
  const plainLine = line => !DATE.test(line) && yen(line) === undefined && !statusOf([line]);

  const settle = async (count, wait) => {
    try {
      await page.waitForFunction(`(${dom})('count',${JSON.stringify(LINK)}) > ${count}`, null, {timeout: wait, polling: 100});
      return true;
    } catch (error) {
      if (error.name !== 'TimeoutError') throw error;
      return false;
    }
  };

  const entries = new Map();
  // Loads the whole visible list: Mercari appends entries on scroll, and some views use a "もっと見る" button.
  const loadAll = async () => {
    for (let rounds = 0; rounds < 5000; rounds++) {
      const before = await run('links', LINK);
      progress.list({found: Math.max(entries.size, before.length)});
      const more = page.locator('button, [role=button]').filter({hasText: /もっと見る|さらに表示|もっと読み込む|さらに読み込む/}).filter({visible: true});
      if (await more.count()) await more.first().click();
      else await run('scroll');
      let grew = await settle(before.length, 3000);
      if (!grew && await run('busy')) grew = await settle(before.length, 20000);
      if (!grew) return;
      if (since) {
        // Entries are newest first; their list date never precedes the purchase.
        const added = (await run('links', LINK)).slice(before.length);
        if (added.length && added.every(entry => (isoDate(entry.lines.find(l => DATE.test(l))) ?? '9999') < since)) return;
      }
    }
    fail('purchase list never stopped growing');
  };

  const gather = async () => {
    await loadAll();
    const found = await run('links', LINK);
    if (!found.length && !await run('empty')) {
      const notice = await run('broken');
      fail(notice ? `the purchase history did not load; the page says "${notice}"` : 'no purchases or empty-history notice found; unknown list layout');
    }
    for (const entry of found) if (!entries.has(entry.url)) entries.set(entry.url, entry);
  };
  // The history may be split into tabs (取引中 / 過去の取引).
  const tabs = page.locator('[role=tab]');
  const tabCount = await tabs.count();
  if (tabCount < 2) await gather();
  else for (let i = 0; i < tabCount; i++) {
    if (await tabs.nth(i).getAttribute('aria-selected') !== 'true') {
      const shown = JSON.stringify((await run('links', LINK)).map(e => e.url));
      await tabs.nth(i).click();
      await page.waitForFunction(`JSON.stringify((${dom})('links',${JSON.stringify(LINK)}).map(e => e.url)) !== ${JSON.stringify(shown)} || (${dom})('empty')`, null, {timeout: 10000, polling: 100})
        .catch(error => { if (error.name !== 'TimeoutError') throw error; });
    }
    if (!onList()) fail('purchase tab left the purchase history');
    await gather();
  }

  const PURCHASED = '購入日時|購入日|注文日時|注文日';
  const detailStatus = lines => statusOf(lines.filter(l => /ました|ください|お待ち/.test(l)));
  // Mercari fills a transaction page in after it loads. Wait until its details appear and stop changing.
  const details = async () => {
    const end = Date.now() + 20000;
    let previous;
    for (;;) {
      const detail = await run('detail');
      const current = JSON.stringify(detail);
      const complete = isoDate(field(detail.lines, PURCHASED)) || detailStatus(detail.lines) === 'cancelled';
      if ((complete && current === previous) || Date.now() > end) return detail;
      previous = current;
      await page.waitForTimeout(250);
    }
  };

  const done = new Set(progress.references);
  const send = async line => {
    if (done.has(line.reference)) return; // A multi-product Shops order is reachable from each product's entry.
    done.add(line.reference);
    await emit(line, page.url());
  };
  const wanted = [...entries.values()]
    .map(entry => ({...entry, listDate: isoDate(entry.lines.find(l => DATE.test(l))), listStatus: statusOf(entry.lines)}))
    .filter(({listDate, listStatus}) => !(since && listDate && listDate < since) && listStatus !== 'cancelled');
  progress.list({found: wanted.length, total: wanted.length});
  for (const {listDate, listStatus, ...entry} of wanted) {
    if (!progress.begin(entry.url, listDate)) continue;
    await visit(entry.url);
    const path = new URL(page.url()).pathname;
    const id = new RegExp(LINK).test(path) && path.split('/').filter(Boolean).at(-1);
    if (!id) fail(`transaction ${entry.url} opened an unexpected page`);
    const where = `transaction ${id}`;
    const {lines, items, products, photos} = await details();
    const status = listStatus ?? detailStatus(lines);
    if (status === 'cancelled') { progress.end(); continue; }
    const purchased = isoDate(field(lines, PURCHASED));
    if (!purchased) {
      const notice = await run('broken');
      fail(notice ? `${where} did not load; the page says "${notice}"` : `${where} has no purchase date`);
    }
    const order = /^[A-Za-z0-9_-]+$/.exec(field(lines, '注文番号|注文ID|取引ID') || '')?.[0] ?? id;
    const sellerText = field(lines, '出品者情報|出品者|ショップ名|ショップ');
    const seller = sellerText && plainLine(sellerText) && !/^[\d.\s]+$/.test(sellerText) ? sellerText : undefined;
    const delivered = isoDate(field(lines, '受取日時|受け取り日時|到着日時|取引完了日時'));
    const common = {purchased, currency: 'JPY', order_id: order, status, delivered, seller};

    if (products.length > 1) {
      for (const [product, row] of products) {
        const title = row.find(l => plainLine(l) && !/^(?:数量|個数|小計)/.test(l));
        const price = yen(row.find(l => yen(l) !== undefined && !/^小計/.test(l)));
        const subtotal = amount(row, '小計');
        const rest = row.filter(l => l !== title);
        const labelled = field(rest, '数量|個数');
        const qtyText = labelled !== undefined ? /^(\d+)/.exec(labelled)
          : rest.map(l => /^(?:[¥￥][\d,]+\s*)?[×✕]\s*(\d+)/.exec(l)).find(Boolean) ?? ['', '1'];
        const quantity = Number(qtyText?.[1]);
        if (!title || price === undefined || !(quantity > 0)) fail(`${where} product ${product} is missing a title, price or quantity`);
        await send({...common, reference: `${order}:${product}`, title, quantity, total: String(subtotal ?? price * quantity),
          photo_url: photos[`product:${product}`]});
      }
      progress.end();
      continue;
    }

    const price = amount(lines, '商品代金|商品価格|商品金額|小計');
    if (price === undefined) fail(`${where} has no item price`);
    const fee = amount(lines, '支払い手数料|決済手数料|手数料') ?? 0;
    const shipping = amount(lines, '配送料|送料') ?? (lines.some(l => /送料込み|出品者負担|送料無料/.test(l)) ? 0 : undefined);
    const discount = amount(lines, 'クーポン利用|クーポン割引|クーポン|割引|値引き');
    const tax = amount(lines, 'うち消費税|消費税');
    const paid = amount(lines, '支払い金額');
    const quantity = Number(/^\d+/.exec(field(lines, '数量|個数') || '1')?.[0]);
    if (!(quantity > 0)) fail(`${where} has an invalid quantity`);
    const single = products[0]?.[1] ?? items.find(([item]) => item === id)?.[1];
    const title = field(lines, '商品名') || single?.find(plainLine) || entry.lines.find(plainLine);
    if (!title) fail(`${where} has no item title`);
    await send({...common, reference: order, title, quantity, total: String(price),
      photo_url: products.length ? photos[`product:${products[0][0]}`] : photos[`item:${id}`],
      paid: paid === undefined ? undefined : String(paid),
      fee: fee ? String(fee) : undefined,
      shipping: shipping === undefined ? undefined : String(shipping),
      discount: discount === undefined ? undefined : String(discount),
      tax: tax === undefined ? undefined : String(tax)});
    progress.end();
  }
}

// Requests are signed with a key that Chrome will not export.
mercari.deviceKey = true;

// Runs in the page. Looks through open shadow roots for a purchase or the empty-history notice.
mercari.signedIn = () => {
  if (!/^\/mypage\/purchases(?:\/|$)/.test(location.pathname)) return false;
  const found = root => [...root.querySelectorAll('*')].some(el => (el.shadowRoot && found(el.shadowRoot))
    || (el.localName === 'a' && el.href && /^\/(?:shops\/)?transaction\/[A-Za-z0-9_-]+\/?$/.test(new URL(el.href).pathname))
    || (!el.childElementCount && el.getClientRects().length > 0 && /(?:商品|取引|購入履歴)(?:は|が)(?:まだ)?ありません/.test(el.textContent)));
  return found(document);
};
