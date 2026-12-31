async function rakuten({ page, start, visit, emit, since, progress }) {
  const LIST_URL = 'https://order.my.rakuten.co.jp/purchase-history/order-list';
  const ORDER_HOST = 'order.my.rakuten.co.jp';
  const BOOKS_HOST = 'books.rakuten.co.jp';
  const BICCAMERA_HOST = 'biccamera.rakuten.co.jp';
  const BICCAMERA_SHOP_ID = '269553';
  const MAX_PAGES = 1000;

  if (since !== null && since !== undefined && !/^\d{4}-\d{2}-\d{2}$/.test(since)) {
    throw new Error(`rakuten: invalid since date ${JSON.stringify(since)}`);
  }
  const cutoff = since || null;

  const fail = (message) => {
    throw new Error(`rakuten: ${message}`);
  };

  const nfkc = (value) => String(value).normalize('NFKC').replace(/\s+/g, ' ').trim();

  const isoDay = (y, m, d) => {
    const year = Number(y);
    const month = Number(m);
    const day = Number(d);
    const date = new Date(Date.UTC(year, month - 1, day));
    if (date.getUTCFullYear() !== year || date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) {
      return null;
    }
    return date.toISOString().slice(0, 10);
  };

  // Order dates are Japan-local calendar days; instants are shifted to JST (UTC+9, no DST).
  const jstDayFromInstant = (ms) => {
    if (!Number.isFinite(ms)) return null;
    return new Date(ms + 9 * 3600 * 1000).toISOString().slice(0, 10);
  };

  const parseDate = (value, what) => {
    let day = null;
    if (typeof value === 'number') {
      day = jstDayFromInstant(value);
    } else if (typeof value === 'string') {
      const s = nfkc(value);
      if (/^\d{4}-\d{2}-\d{2}T[\d:.]+(?:Z|[+-]\d{2}:?\d{2})$/i.test(s)) {
        day = jstDayFromInstant(Date.parse(s));
      } else {
        const m = s.match(/^(\d{4})\s*[-/.年]\s*(\d{1,2})\s*[-/.月]\s*(\d{1,2})(?!\d)/);
        if (m) day = isoDay(m[1], m[2], m[3]);
      }
    }
    if (!day) fail(`unparseable ${what} ${JSON.stringify(value)}`);
    return day;
  };

  // Japanese prices are whole yen, e.g. 1980, "1,980", "1,980円", "￥1,980".
  const parseYen = (value, what) => {
    if (typeof value === 'number') {
      if (!Number.isSafeInteger(value) || value < 0) fail(`invalid ${what} ${value}`);
      return value;
    }
    if (typeof value === 'string') {
      const s = nfkc(value).replace(/^[¥\\]\s*/, '').replace(/\s*円$/, '').replace(/,/g, '');
      if (/^\d+$/.test(s)) return Number(s);
    }
    return fail(`unparseable ${what} ${JSON.stringify(value)}`);
  };

  const parseQuantity = (value, what) => {
    const n = typeof value === 'number' ? value : /^\d+$/.test(nfkc(value ?? '')) ? Number(nfkc(value)) : NaN;
    if (!Number.isSafeInteger(n) || n < 1) fail(`invalid ${what} ${JSON.stringify(value)}`);
    return n;
  };

  // Item thumbnails come in page sizes; ask the image CDNs for one fit for a 256px thumbnail.
  const photoUrl = (src) => {
    const url = typeof src === 'string' && URL.canParse(src, LIST_URL) ? new URL(src, LIST_URL) : null;
    if (!url || url.protocol !== 'https:') return undefined;
    if (url.hostname === 'thumbnail.image.rakuten.co.jp') url.searchParams.set('_ex', '256x256');
    if (url.hostname === 'tshop.r10s.jp' && url.searchParams.has('downsize')) url.search = '?downsize=256:*';
    return url.href;
  };

  const readState = () =>
    page.evaluate(() => {
      const live = window.__INITIAL_STATE__;
      if (live && typeof live === 'object') return JSON.parse(JSON.stringify(live));
      for (const script of document.querySelectorAll('script:not([src])')) {
        const text = script.textContent || '';
        const marker = text.indexOf('__INITIAL_STATE__');
        if (marker < 0) continue;
        const open = text.indexOf('{', text.indexOf('=', marker));
        if (open < 0) continue;
        let depth = 0;
        let quote = null;
        for (let i = open; i < text.length; i++) {
          const ch = text[i];
          if (quote) {
            if (ch === '\\') i++;
            else if (ch === quote) quote = null;
          } else if (ch === '"') {
            quote = ch;
          } else if (ch === '{') {
            depth++;
          } else if (ch === '}' && --depth === 0) {
            return JSON.parse(text.slice(open, i + 1));
          }
        }
      }
      return null;
    });

  const listPagination = () =>
    page.evaluate(() => {
      const next = document.querySelector('button[class*="navigation-button-right"]');
      const pages = [...document.querySelectorAll('button[class^="page-button"], button[class*=" page-button"]')]
        .map((b) => Number((b.textContent || '').trim()))
        .filter((n) => Number.isInteger(n) && n > 0);
      return {
        hasNextButton: !!next,
        nextActive: !!(next && next.querySelector('span[class*="button-label-active"]')),
        maxPage: pages.length ? Math.max(...pages) : null,
      };
    });

  const detailTarget = (order) => {
    let url;
    try {
      url = new URL(order.detailUrl, LIST_URL);
    } catch {
      fail(`order ${order.orderNumber} has invalid detail URL ${JSON.stringify(order.detailUrl)}`);
    }
    if (url.protocol !== 'https:') fail(`order ${order.orderNumber} detail URL is not HTTPS`);
    if (url.hostname === BICCAMERA_HOST) {
      const u = new URL('https://order.my.rakuten.co.jp/purchase-history');
      u.searchParams.set('order_number', order.orderNumber);
      u.searchParams.set('shop_id', BICCAMERA_SHOP_ID);
      u.searchParams.set('act', 'detail_page_view');
      return { kind: 'ichiba', url: u.href };
    }
    if (url.hostname === ORDER_HOST) return { kind: 'ichiba', url: url.href };
    if (url.hostname === BOOKS_HOST) return { kind: 'books', url: url.href };
    return fail(`order ${order.orderNumber} has unsupported detail host ${url.hostname}`);
  };

  const ichibaLines = async (order) => {
    const state = await readState();
    const data = state && state.orderData;
    const items = data && data.itemObject && data.itemObject.itemList;
    if (!Array.isArray(items) || items.length === 0) {
      fail(`order ${order.orderNumber} detail page has no item list`);
    }
    const summaryNumber = data.orderSummary && data.orderSummary.orderNumber;
    if (typeof summaryNumber === 'string' && nfkc(summaryNumber) !== order.orderNumber) {
      fail(`detail page shows order ${summaryNumber}, expected ${order.orderNumber}`);
    }
    const shippingFee = data.itemObject.shippingFee;
    return {
      lines: items.map((item, i) => ({
        title: nfkc(item.itemName ?? ''),
        price: parseYen(item.price, `price of order ${order.orderNumber} line ${i + 1}`),
        // The shop sets an item it could not supply to zero.
        quantity: item.units === 0 ? 0 : parseQuantity(item.units, `quantity of order ${order.orderNumber} line ${i + 1}`),
        photo: photoUrl(item.itemImagePC || item.itemImageSP),
      })),
      shipping:
        shippingFee === undefined || shippingFee === null || shippingFee === ''
          ? null
          : parseYen(shippingFee, `shipping of order ${order.orderNumber}`),
    };
  };

  const booksLines = async (order) => {
    const scraped = await page.evaluate(() => {
      const text = (el) => (el ? el.textContent : null);
      return {
        items: [...document.querySelectorAll('li.item')].map((li) => ({
          title: text(li.querySelector('.item-detail__title')),
          price: text(li.querySelector('.item-detail__price > span')),
          quantity: text(li.querySelector('.item-detail__order > span')),
          photo: li.querySelector('.item-image__link img, .item-image img')?.src ?? null,
        })),
        accounting: [...document.querySelectorAll('.receipt-table__accounting > .receipt-table__row')].map(
          (row) => row.textContent || '',
        ),
      };
    });
    if (scraped.items.length === 0) fail(`books order ${order.orderNumber} detail page has no items`);
    const lines = scraped.items.map((item, i) => {
      const where = `books order ${order.orderNumber} line ${i + 1}`;
      if (item.title === null || item.price === null || item.quantity === null) fail(`${where} is incomplete`);
      return {
        title: nfkc(item.title),
        price: parseYen(item.price, `price of ${where}`),
        quantity: parseQuantity(item.quantity, `quantity of ${where}`),
        photo: photoUrl(item.photo),
      };
    });
    let shipping = null;
    for (const row of scraped.accounting) {
      const m = nfkc(row).match(/^送料\s*(.*)$/);
      if (m) shipping = m[1] === '無料' ? 0 : parseYen(m[1], `shipping of books order ${order.orderNumber}`);
    }
    return { lines, shipping };
  };

  const parseList = (state, pageNumber) => {
    const data = state && state.orderListData;
    if (!data || !Array.isArray(data.orderList)) fail(`order list page ${pageNumber} has no orderListData.orderList`);
    const orders = data.orderList.map((raw, i) => {
      const where = `order list page ${pageNumber} entry ${i + 1}`;
      const orderNumber = typeof raw.orderNumber === 'string' ? nfkc(raw.orderNumber) : '';
      if (!orderNumber) fail(`${where} has no order number`);
      if (typeof raw.orderDetailsUrl !== 'string' || !raw.orderDetailsUrl.trim()) {
        fail(`order ${orderNumber} has no detail URL`);
      }
      return {
        orderNumber,
        purchased: parseDate(raw.orderDate, `date of order ${orderNumber}`),
        shop: typeof raw.shopName === 'string' ? nfkc(raw.shopName) : '',
        detailUrl: raw.orderDetailsUrl.trim(),
      };
    });
    const found = Number.isSafeInteger(data.ordersFound) ? data.ordersFound : null;
    const size = Number.isSafeInteger(data.pageSize) && data.pageSize > 0 ? data.pageSize : null;
    return { orders, found, size };
  };

  const listUrl = (n) => {
    const u = new URL(LIST_URL);
    u.searchParams.set('page', String(n));
    return u.href;
  };

  const current = new URL(page.url(), LIST_URL);
  const onFirstListPage =
    current.hostname === ORDER_HOST &&
    /^\/purchase-history\/order-list\/?$/.test(current.pathname) &&
    (current.searchParams.get('page') || '1') === '1' &&
    !current.searchParams.has('order_year') &&
    !current.searchParams.has('order_month');
  if (!onFirstListPage) await visit(listUrl(1));

  const seen = new Set();
  let newestAllowed = null;
  let listed = 0;
  for (let pageNumber = 1; ; pageNumber++) {
    if (pageNumber > MAX_PAGES) fail(`more than ${MAX_PAGES} order list pages`);
    if (pageNumber > 1) await visit(listUrl(pageNumber));

    const { orders, found, size } = parseList(await readState(), pageNumber);
    if (orders.length === 0) {
      if (found !== null && size !== null && (pageNumber - 1) * size < found) {
        fail(`order list page ${pageNumber} is empty but ${found} orders were reported`);
      }
      break;
    }
    const nav = await listPagination();

    const fresh = orders.filter((o) => !seen.has(o.orderNumber));
    if (fresh.length === 0) break; // server clamped an out-of-range page back to the last one
    if (fresh.length !== orders.length) fail(`order list page ${pageNumber} repeats orders from earlier pages`);

    // The list is newest-first; the cutoff logic depends on it.
    let reachedCutoff = false;
    const wanted = [];
    for (const order of orders) {
      if (newestAllowed !== null && order.purchased > newestAllowed) {
        fail(`order ${order.orderNumber} (${order.purchased}) breaks newest-first ordering`);
      }
      newestAllowed = order.purchased;
      seen.add(order.orderNumber);
      if (cutoff !== null && order.purchased < cutoff) reachedCutoff = true;
      else wanted.push(order);
    }

    const more =
      nav.nextActive ||
      (nav.maxPage !== null && pageNumber < nav.maxPage) ||
      (found !== null && size !== null && pageNumber * size < found) ||
      (!nav.hasNextButton && nav.maxPage === null && found === null && orders.length >= (size || 25));
    listed += wanted.length;
    progress.list({ found: listed, total: reachedCutoff || !more ? listed : cutoff === null ? found : null });

    for (const order of wanted) {
      if (!progress.begin(order.orderNumber, order.purchased)) continue;
      const target = detailTarget(order);
      await visit(target.url);
      const { lines, shipping } = target.kind === 'books' ? await booksLines(order) : await ichibaLines(order);
      for (const line of lines) if (!line.title) fail(`order ${order.orderNumber} has an untitled line`);
      const bought = lines.filter((line) => line.quantity > 0).length;
      for (const [i, line] of lines.entries()) {
        if (line.quantity === 0) continue;
        const record = {
          reference: `${order.orderNumber}#${i + 1}`,
          title: line.title,
          purchased: order.purchased,
          currency: 'JPY',
          total: String(line.price * line.quantity),
          quantity: line.quantity,
          order_id: order.orderNumber,
        };
        if (order.shop) record.seller = order.shop;
        if (line.photo) record.photo_url = line.photo;
        // Shipping is charged per order; it can only be attributed to a line when the order has one line.
        if (bought === 1 && shipping !== null) record.shipping = String(shipping);
        await emit(record, target.url);
      }
      progress.end();
    }

    if (reachedCutoff || !more) break;
  }
}

// Runs in the page. The order list, even when empty, is part of the state embedded for a member.
rakuten.signedIn = () => Array.isArray(window.__INITIAL_STATE__?.orderListData?.orderList)
  || [...document.querySelectorAll('script:not([src])')].some(s => /__INITIAL_STATE__[^]*"orderListData"\s*:\s*\{[^]*"orderList"\s*:\s*\[/.test(s.textContent));
