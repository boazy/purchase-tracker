async function aliexpress({page, start, visit, emit, since, progress, pause = ms => page.waitForTimeout(ms)}) {
  // Currencies AliExpress prints without minor units.
  const ZERO = new Set(['JPY', 'KRW', 'CLP', 'VND', 'ISK', 'PYG', 'UGX', 'XOF', 'XAF']);
  // Keys are symbols with spaces removed and upper-cased; null marks a symbol shared by several currencies.
  const SYMBOLS = {
    'US$': 'USD', 'C$': 'CAD', 'CA$': 'CAD', 'A$': 'AUD', 'AU$': 'AUD', 'NZ$': 'NZD', 'HK$': 'HKD',
    'S$': 'SGD', 'SG$': 'SGD', 'MX$': 'MXN', 'R$': 'BRL', 'CLP$': 'CLP', 'COL$': 'COP', 'NT$': 'TWD',
    '€': 'EUR', '£': 'GBP', '₪': 'ILS', 'NIS': 'ILS', 'JP¥': 'JPY', '円': 'JPY', 'CN¥': 'CNY', 'RMB': 'CNY',
    '₩': 'KRW', '₽': 'RUB', 'РУБ': 'RUB', 'РУБ.': 'RUB', 'ZŁ': 'PLN', 'KČ': 'CZK', 'FT': 'HUF', 'LEI': 'RON',
    '₺': 'TRY', 'TL': 'TRY', '₹': 'INR', 'RS.': 'INR', '₴': 'UAH', 'ГРН': 'UAH', 'ГРН.': 'UAH', '₸': 'KZT',
    '₱': 'PHP', '฿': 'THB', 'RM': 'MYR', 'RP': 'IDR', '₫': 'VND', '₦': 'NGN', 'S/': 'PEN', 'R': 'ZAR',
    '$': null, '¥': null, '￥': null, 'KR': null, 'KR.': null,
  };
  const MONTHS = {
    jan: 1, ene: 1, gen: 1, janv: 1, feb: 2, fev: 2, fév: 2, févr: 2, mar: 3, mär: 3, mrz: 3, apr: 4, abr: 4, avr: 4,
    may: 5, mai: 5, mag: 5, jun: 6, juin: 6, giu: 6, jul: 7, juil: 7, lug: 7, aug: 8, ago: 8, aoû: 8, août: 8,
    sep: 9, set: 9, sept: 9, oct: 10, okt: 10, out: 10, ott: 10, nov: 11, dec: 12, dic: 12, dez: 12, déc: 12,
  };
  const READY = '.order-item, .order-empty, [class*="order-empty"], .comet-empty';

  const cookie = (await page.context().cookies()).find(c => c.name === 'aep_usuc_f');
  const preferred = /(?:^|&)c_tp=([A-Z]{3})(?:&|$)/.exec(cookie ? decodeURIComponent(cookie.value) : '')?.[1]
    ?? (new URL(start).hostname === 'www.aliexpress.us' ? 'USD' : null);

  function iso(year, month, day) {
    const date = new Date(Date.UTC(year, month - 1, day));
    if (date.getUTCFullYear() !== year || date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return null;
    return date.toISOString().slice(0, 10);
  }

  // Finds a date in label text such as "Order date: Dec 3, 2023" or "Fecha: 3 dic. 2023".
  function findDate(text) {
    let m = /(\d{4})\s*[-./年]\s*(\d{1,2})\s*[-./月]\s*(\d{1,2})/.exec(text);
    if (m) return iso(+m[1], +m[2], +m[3]);
    const month = word => {
      const w = word.toLowerCase();
      return MONTHS[w] ?? MONTHS[w.slice(0, 4)] ?? MONTHS[w.slice(0, 3)];
    };
    m = /(\p{L}{3,})\.?\s+(\d{1,2}),?\s+(\d{4})/u.exec(text);
    if (m && month(m[1])) return iso(+m[3], month(m[1]), +m[2]);
    m = /(\d{1,2})\.?\s+(?:de\s+)?(\p{L}{3,})\.?,?\s+(?:de\s+)?(\d{4})/u.exec(text);
    if (m && month(m[2])) return iso(+m[3], month(m[2]), +m[1]);
    return null;
  }

  // Parses one displayed amount into a currency and a signed amount in hundredths.
  function money(text, fallback) {
    const value = text.replace(/[\u00a0\u202f\u2009]/g, ' ').trim();
    const numbers = value.match(/\d(?:[\d.,'’ ]*\d)?/g) ?? [];
    if (numbers.length !== 1) throw Error(`Unrecognized AliExpress amount "${value}"`);
    const negative = /[-−]/.test(value);
    const symbol = value.replace(numbers[0], '').replace(/[-−+:]/g, '').replace(/\s+/g, '').toUpperCase();
    let currency = SYMBOLS[symbol];
    if (currency === undefined && /^[A-Z]{3}$/.test(symbol)) currency = symbol;
    if (currency === undefined) throw Error(`Unknown AliExpress currency in "${value}"`);
    currency ??= fallback;
    if (!currency) throw Error(`Ambiguous AliExpress currency in "${value}"`);
    const m = /^(\d{1,3}(?:([ .,'’])\d{3})*|\d+)(?:([.,])(\d{1,2}))?$/.exec(numbers[0]);
    if (!m || (m[2] && m[2] === m[3]) || (m[3] && ZERO.has(currency))) throw Error(`Unrecognized AliExpress amount "${value}"`);
    const units = BigInt(m[1].replace(/\D/g, '')) * 100n + BigInt((m[4] ?? '').padEnd(2, '0') || '0');
    return {currency, units: negative ? -units : units};
  }

  function decimal(units, currency) {
    const sign = units < 0n ? '-' : '';
    const abs = units < 0n ? -units : units;
    if (ZERO.has(currency) && abs % 100n === 0n) return sign + String(abs / 100n);
    return `${sign}${abs / 100n}.${String(abs % 100n).padStart(2, '0')}`;
  }

  try { await page.waitForSelector(READY, {timeout: 30000}); }
  catch { throw Error('Unknown AliExpress order list layout'); }

  // The list appends cards in place when its "View orders" button is pressed, newest first.
  const orders = new Map();
  for (;;) {
    const cards = await page.$$eval('.order-item', els => els.map(card => {
      const clean = s => (s || '').replace(/[\u00a0\u202f\u2009]/g, ' ').replace(/[ \t]+/g, ' ').trim();
      const info = card.querySelector('.order-item-header-right-info') ?? card.querySelector('.order-item-header');
      const link = card.querySelector('a[href*="orderId="]');
      return {
        lines: info ? info.innerText.split('\n').map(clean).filter(Boolean) : [],
        href: link?.getAttribute('href') ?? '',
        status: clean(card.querySelector('.order-item-header-status-text')?.innerText),
        store: clean(card.querySelector('.order-item-store-name')?.innerText),
      };
    }));
    let oldest = null;
    for (const card of cards) {
      let id = /[?&]orderId=(\d+)/.exec(card.href)?.[1];
      for (const line of card.lines) id ??= /(?:^|\D)(\d{10,})(?:\D|$)/.exec(line)?.[1];
      const purchased = card.lines.map(findDate).find(Boolean);
      if (!id || !purchased) throw Error('Unknown AliExpress order card layout');
      oldest = purchased;
      if (!orders.has(id)) orders.set(id, {...card, id, purchased});
    }
    progress.list({found: orders.size});
    if (!cards.length || (since && oldest < since)) break;
    const more = page.locator('.order-more button:visible');
    if (!await more.count() || !await more.first().isEnabled()) break;
    await more.first().click();
    try {
      await page.waitForFunction(n => document.querySelectorAll('.order-item').length > n, cards.length, {timeout: 30000});
    } catch {
      if (await more.count() && await more.first().isEnabled()) throw Error('AliExpress order list did not load more orders');
      break;
    }
  }

  // Unpaid orders are not purchases yet.
  const wanted = [...orders.values()].filter(order => !(since && order.purchased < since)
    && !/awaiting payment|pending payment|payment pending|unpaid/i.test(order.status));
  progress.list({found: wanted.length, total: wanted.length});
  // The page prints a bare "$" for several currencies, but the data behind it names the one charged.
  let data = [];
  let refuse = () => {};
  page.on('response', response => {
    if (!/mtop\.aliexpress\.trade\.buyer\.order\.detail/.test(response.url())) return;
    const refused = refuse;
    data.push(response.text().catch(() => '').then(text => {
      if (/FAIL_SYS_USER_VALIDATE|RGV587_ERROR/.test(text)) refused();
      return text;
    }));
  });
  // AliExpress refuses order details for a while when they are read too quickly.
  const PACE = 1500;
  const BACKOFF = [30000, 60000, 120000];
  let first = true;
  for (const order of wanted) {
    if (!progress.begin(order.id, order.purchased)) continue;
    if (!first) await pause(PACE);
    first = false;
    const detailsUrl = new URL(order.href || `/p/order/detail.html?orderId=${order.id}`, start).href;
    // Now and then the page loads without the order; loading it again helps.
    for (let blank = 0, refusals = 0; ;) {
      data = [];
      const refused = new Promise(resolve => { refuse = () => resolve('refused'); });
      await visit(detailsUrl);
      const outcome = await Promise.race([refused,
        page.waitForSelector('.order-detail-item-content', {timeout: 15000}).then(() => 'ready', () => 'blank')]);
      if (outcome === 'ready') break;
      if (outcome === 'refused') {
        if (refusals === BACKOFF.length) throw Error('AliExpress is limiting how many orders can be read; wait a while before the next sync');
        await pause(BACKOFF[refusals++]);
      } else if (++blank === 3) throw Error('AliExpress order page showed no items in 3 attempts');
    }
    const detail = await page.evaluate(() => {
      const clean = s => (s || '').replace(/[\u00a0\u202f\u2009]/g, ' ').replace(/\s+/g, ' ').trim();
      // Prices are split into per-character spans; drop struck-through originals and quantities.
      const amount = el => {
        if (!el) return '';
        const copy = el.cloneNode(true);
        copy.querySelectorAll('del, s, strike, [class*="origin"], [class*="quantity"]').forEach(n => n.remove());
        return clean(copy.textContent);
      };
      // The product image is an <img> or the background of the line's image link.
      const photo = row => {
        const el = row.querySelector('[class*="item-content-img"], [class*="item-img"]');
        const img = el?.matches('img') ? el : el?.querySelector('img');
        const src = img ? img.getAttribute('src') : /url\(\s*["']?([^"')]+)/.exec(el ? getComputedStyle(el).backgroundImage : '')?.[1];
        const url = src && URL.canParse(src, location.href) ? new URL(src, location.href) : null;
        return url && url.protocol === 'https:' ? url.href : undefined;
      };
      return {
        rows: [...document.querySelectorAll('.order-detail-item-content')].map(row => ({
          title: clean(row.querySelector('.item-title')?.innerText),
          href: row.querySelector('a[href*="/item/"]')?.getAttribute('href') ?? '',
          sku: clean(row.querySelector('.item-sku-attr')?.innerText),
          quantity: clean(row.querySelector('.item-price-quantity')?.innerText),
          price: amount(row.querySelector('.item-price')),
          photo: photo(row),
        })),
        summary: [...document.querySelectorAll('.order-price-item')].map(row => {
          const cells = [...row.children];
          return cells.length < 2 ? null : [clean(cells[0].innerText), amount(cells[cells.length - 1])];
        }).filter(Boolean),
        body: document.body.innerText,
      };
    });
    if (!detail.body.includes(order.id) || !detail.rows.length) throw Error('Unexpected AliExpress order detail');

    const codes = new Set((await Promise.all(data)).filter(text => text.includes(order.id))
      .flatMap(text => [...text.matchAll(/"currencyCode"\s*:\s*"([A-Z]{3})"/g)].map(match => match[1])));
    const charged = codes.size === 1 ? [...codes][0] : preferred;
    const lines = detail.rows.map(row => {
      const quantity = /^[x×]?\s*(\d+)$/i.exec(row.quantity)?.[1];
      const absent = [!row.title && 'title', !row.price && 'price', !(+quantity >= 1) && 'quantity'].filter(Boolean);
      if (absent.length) throw Error(`Incomplete AliExpress order line: no ${absent.join(' or ')}`);
      const price = money(row.price, charged);
      return {row, quantity: +quantity, price, product: /\/item\/(\d+)\.html/.exec(row.href)?.[1]};
    });
    const currency = lines[0].price.currency;
    if (lines.some(line => line.price.currency !== currency)) throw Error('Mixed currencies in AliExpress order');

    // Order-level charges belong to a line only when the order has exactly one.
    const charges = {};
    if (lines.length === 1) {
      for (const [label, value] of detail.summary) {
        const kind = /discount|coupon|promo|saving|coin|descuento|cup[oó]n|remise|rabatt|desconto|sconto/i.test(label) ? 'discount'
          : /tax|vat|gst|impuesto|iva|tva|mwst|imposto/i.test(label) ? 'tax'
          : /shipping|delivery|env[ií]o|livraison|versand|frete|spedizione/i.test(label) ? 'shipping' : null;
        if (!kind) continue;
        let units;
        if (!/\d/.test(value) && /free|gratis|gratuit|kostenlos|grátis/i.test(value)) units = 0n;
        else {
          const parsed = money(value, currency);
          if (parsed.currency !== currency) throw Error('Mixed currencies in AliExpress order');
          units = parsed.units < 0n ? -parsed.units : parsed.units;
        }
        charges[kind] = (charges[kind] ?? 0n) + units;
      }
    }
    const deliveredText = /(?:delivered|delivery completed)\s*(?:on\b|:)?\s*([^\n]{0,40})/i.exec(detail.body)?.[1];
    const delivered = deliveredText ? findDate(deliveredText) ?? undefined : undefined;

    const counts = new Map();
    for (const [index, line] of lines.entries()) {
      const key = line.product ?? `line${index + 1}`;
      const n = (counts.get(key) ?? 0) + 1;
      counts.set(key, n);
      await emit({
        reference: `${order.id}:${key}${n > 1 ? ':' + n : ''}`,
        title: line.row.sku ? `${line.row.title} (${line.row.sku})` : line.row.title,
        purchased: order.purchased,
        currency,
        total: decimal(line.price.units * BigInt(line.quantity), currency),
        quantity: line.quantity,
        seller: order.store || undefined,
        tax: charges.tax === undefined ? undefined : decimal(charges.tax, currency),
        shipping: charges.shipping === undefined ? undefined : decimal(charges.shipping, currency),
        discount: charges.discount === undefined ? undefined : decimal(charges.discount, currency),
        status: order.status || undefined,
        delivered,
        order_id: order.id,
        photo_url: line.row.photo,
      }, detailsUrl);
    }
    progress.end();
  }
}

// Runs in the page.
aliexpress.signedIn = () => /\/order\//.test(location.pathname)
  && !!document.querySelector('.order-item, .order-empty, [class*="order-empty"], .comet-empty');
