async function amazon({ page, start, visit, emit, since, progress }) {
  const HOST_CURRENCY = {
    'co.jp': 'JPY', com: 'USD', ca: 'CAD', 'com.mx': 'MXN', 'com.br': 'BRL', 'co.uk': 'GBP',
    de: 'EUR', fr: 'EUR', it: 'EUR', es: 'EUR', nl: 'EUR', 'com.be': 'EUR', ie: 'EUR',
    se: 'SEK', pl: 'PLN', 'com.tr': 'TRY', ae: 'AED', sa: 'SAR', sg: 'SGD', in: 'INR',
    'com.au': 'AUD', eg: 'EGP', 'co.za': 'ZAR',
  };
  const CODES = new Set(Object.values(HOST_CURRENCY));
  const ZERO_DECIMAL = new Set(['JPY']);
  const SYMBOLS = {
    'US$': 'USD', 'CDN$': 'CAD', 'C$': 'CAD', 'MX$': 'MXN', 'A$': 'AUD', 'AU$': 'AUD', 'S$': 'SGD',
    'R$': 'BRL', 'JP¥': 'JPY', '￥': 'JPY', '¥': 'JPY', '円': 'JPY', '£': 'GBP', '€': 'EUR',
    '₹': 'INR', 'Rs': 'INR', 'Rs.': 'INR', 'zł': 'PLN', '₺': 'TRY', 'TL': 'TRY',
  };
  const DOLLAR = new Set(['USD', 'CAD', 'MXN', 'AUD', 'SGD']);
  const MONTHS = {};
  [
    ['january jan januar jän janvier janv enero ene gennaio gen januari janeiro stycznia ocak', 1],
    ['february feb februar février fevrier févr fevr febrero febbraio februari fevereiro fev lutego şubat subat', 2],
    ['march mar märz maerz mär mars marzo maart mrt março marco marca mart', 3],
    ['april apr avril avr abril abr aprile kwietnia nisan', 4],
    ['may mai mayo maggio mag mei maio maj maja mayıs mayis', 5],
    ['june jun juni juin junio giugno giu junho czerwca haziran', 6],
    ['july jul juli juillet juil julio luglio lug julho lipca temmuz', 7],
    ['august aug août aout agosto ago augustus augusti sierpnia ağustos agustos', 8],
    ['september sep sept septembre septiembre setiembre settembre set setembro września wrzesnia eylül eylul', 9],
    ['october oct oktober octobre octubre ottobre ott outubro out okt października pazdziernika ekim', 10],
    ['november nov novembre noviembre novembro listopada kasım kasim', 11],
    ['december dec dezember dez décembre decembre déc diciembre dic dicembre dezembro grudnia aralık aralik', 12],
  ].forEach(([names, month]) => names.split(' ').forEach((name) => { MONTHS[name] = month; }));

  const origin = new URL(start);
  if (origin.protocol !== 'https:') throw new Error(`amazon: start URL must be HTTPS: ${start}`);
  const suffix = (origin.hostname.match(/^(?:www\.)?amazon\.(.+)$/) || [])[1];
  const hostCurrency = suffix && HOST_CURRENCY[suffix];
  if (!hostCurrency) throw new Error(`amazon: unsupported Amazon host ${origin.hostname}`);
  if (since != null && !/^\d{4}-\d{2}-\d{2}$/.test(since)) throw new Error(`amazon: invalid since ${since}`);

  let current = start;
  const go = async (url) => {
    const target = new URL(url, current);
    if (target.origin !== origin.origin) throw new Error(`amazon: refusing off-site URL ${target.href}`);
    await visit(target.href);
    current = target.href;
  };
  const absolute = (href) => {
    const url = new URL(href, current);
    return url.origin === origin.origin ? url.href : null;
  };

  const iso = (y, m, d) => {
    const date = new Date(Date.UTC(y, m - 1, d));
    if (date.getUTCFullYear() !== y || date.getUTCMonth() !== m - 1 || date.getUTCDate() !== d) return null;
    return `${String(y).padStart(4, '0')}-${String(m).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
  };
  // Finds the earliest date in text; `y` is null when the text omits the year.
  const findDate = (text) => {
    const found = [];
    const add = (index, y, m, d) => { if (m && d >= 1 && d <= 31) found.push({ index, y, m, d }); };
    const month = (word) => MONTHS[word.toLowerCase().replace(/\.$/, '')];
    for (const r of text.matchAll(/(\d{4})\s*年\s*(\d{1,2})\s*月\s*(\d{1,2})\s*日/g)) add(r.index, +r[1], +r[2], +r[3]);
    for (const r of text.matchAll(/(?<![\d年])(\d{1,2})\s*月\s*(\d{1,2})\s*日/g)) add(r.index, null, +r[1], +r[2]);
    for (const r of text.matchAll(/(?<![\d-])(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})(?!\d)/g)) add(r.index, +r[1], +r[2], +r[3]);
    for (const r of text.matchAll(/(?<![\p{L}\d])(\p{L}+)\.?\s+(\d{1,2})(?:st|nd|rd|th)?(?:,?\s+(\d{4}))?(?!\d)/gu)) add(r.index, r[3] ? +r[3] : null, month(r[1]), +r[2]);
    for (const r of text.matchAll(/(?<!\d)(\d{1,2})\.?\s+(?:de\s+)?(\p{L}+)\.?(?:,?\s+(?:de\s+)?(\d{4}))?(?![\p{L}\d])/gu)) add(r.index, r[3] ? +r[3] : null, month(r[2]), +r[1]);
    found.sort((a, b) => a.index - b.index || (b.y ? 1 : 0) - (a.y ? 1 : 0));
    return found[0] || null;
  };
  const fullDate = (text) => {
    const date = text && findDate(text);
    return date && date.y ? iso(date.y, date.m, date.d) : null;
  };

  const minorDigits = (currency) => (ZERO_DECIMAL.has(currency) ? 0 : 2);
  const parseMoney = (text) => {
    if (!text) return null;
    const r = text.replace(/[\u00a0\u202f]/g, ' ').match(/([-−–])?\s*(US\$|CDN\$|MX\$|AU\$|C\$|A\$|S\$|R\$|JP¥|Rs\.?|R(?=\s?\d)|[A-Z]{3}(?=\s?\d)|￥|¥|\$|£|€|₹|₺)?\s*([-−–])?\s*(?<![\d.,])(\d{1,3}(?:[ .,']\d{3})+(?:[.,]\d{1,2})?|\d+(?:[.,]\d{1,2})?)(?![\d])\s*(€|円|zł|kr|₺|TL|[A-Z]{3}\b)?/);
    if (!r) return null;
    const mark = r[2] || r[5];
    let currency = hostCurrency;
    if (mark === '$') currency = DOLLAR.has(hostCurrency) ? hostCurrency : 'USD';
    else if (mark === 'kr') currency = hostCurrency === 'SEK' ? 'SEK' : null;
    else if (mark === 'R') currency = hostCurrency === 'ZAR' ? 'ZAR' : null;
    else if (mark && SYMBOLS[mark]) currency = SYMBOLS[mark];
    else if (mark && CODES.has(mark)) currency = mark;
    else if (mark) currency = null;
    if (!currency) throw new Error(`amazon: unknown currency in "${text}"`);
    const digits = minorDigits(currency);
    const amount = r[4].replace(/[ ']/g, '');
    const sep = Math.max(amount.lastIndexOf('.'), amount.lastIndexOf(','));
    let whole = amount;
    let fraction = '';
    if (sep >= 0 && amount.length - sep - 1 <= 2) {
      whole = amount.slice(0, sep);
      fraction = amount.slice(sep + 1);
    }
    whole = whole.replace(/[.,]/g, '');
    if (digits === 0 && fraction && Number(fraction) !== 0) throw new Error(`amazon: fractional ${currency} amount "${text}"`);
    const minor = Number(whole) * 10 ** digits + (digits ? Number(fraction.padEnd(digits, '0')) : 0);
    if (!Number.isSafeInteger(minor)) throw new Error(`amazon: unparseable amount "${text}"`);
    return { currency, minor: r[1] || r[3] ? -minor : minor };
  };
  const formatMoney = (minor, currency) => {
    const digits = minorDigits(currency);
    const sign = minor < 0 ? '-' : '';
    const abs = Math.abs(minor);
    if (!digits) return sign + String(abs);
    const scale = 10 ** digits;
    return `${sign}${Math.floor(abs / scale)}.${String(abs % scale).padStart(digits, '0')}`;
  };

  const normalizeStatus = (text) => {
    if (!text) return null;
    if (/キャンセル|cancel|storniert|annulé|annulée|annullato|cancelad|geannuleerd|avbruten|anulowan|iptal/i.test(text)) return 'cancelled';
    if (/返金済|返金完了|refunded|refund (?:issued|complete)|erstattet|remboursé|reembolsado|rimborsato|terugbetaald|återbetald|zwrócono|iade edildi/i.test(text)) return 'refunded';
    if (/返品済|返品完了|return(?:ed)? complete|returned|zurückgegeben|zurückgesendet|retourné|devuelto|restituito|geretourneerd|returnerad/i.test(text)) return 'returned';
    if (/配達済|お届け済|配達完了|delivered|zugestellt|livré|entregado|entregue|consegnato|bezorgd|levererad|dostarczon|teslim edildi/i.test(text)) return 'delivered';
    if (/発送済|配送中|出荷済|shipped|on the way|out for delivery|versandt|unterwegs|expédié|enviado|spedito|verzonden|skickad|wysłan|kargoya verildi/i.test(text)) return 'shipped';
    return null;
  };

  const ID = /\b(\d{3}-\d{7}-\d{7}|D\d{2}-\d{7}-\d{7})\b/;

  // Page images carry size and experiment parts in their path; ask for the image itself at thumbnail size.
  const photoUrl = (src) => {
    const url = src && URL.canParse(src) ? new URL(src) : null;
    const image = url && url.protocol === 'https:' && url.pathname.match(/^\/images\/(?:W\/[^/]+\/images\/)?I\/([^/.]+)\.(?:[^/]*\.)?(jpe?g|png|gif)$/i);
    return image ? `https://${url.host}/images/I/${image[1]}._SL256_.${image[2]}` : null;
  };

  const readList = () => page.evaluate(() => {
    const clean = (s) => (s || '').replace(/\s+/g, ' ').trim();
    const select = document.querySelector('select[name="timeFilter"], select[name="orderFilter"], select#time-filter, select#orderFilter');
    const cards = [...document.querySelectorAll('.js-order-card, .order-card')].filter((card) => !card.parentElement.closest('.js-order-card, .order-card'));
    const next = document.querySelector('.a-pagination li.a-last:not(.a-disabled) a[href]');
    return {
      filter: select && {
        name: select.getAttribute('name') || (select.id === 'orderFilter' ? 'orderFilter' : 'timeFilter'),
        action: select.form ? select.form.getAttribute('action') : null,
        values: [...select.options].map((option) => option.value),
        selected: select.value,
      },
      active: Number(clean(document.querySelector('.a-pagination li.a-selected')?.textContent)) || null,
      last: Math.max(0, ...[...document.querySelectorAll('.a-pagination li')].map((li) => Number(clean(li.textContent)) || 0)),
      next: next && next.getAttribute('href'),
      cards: cards.map((card) => {
        const header = card.querySelector('.order-header, .order-info, .a-box.order-header');
        const details = card.querySelector('a[href*="order-details"], a[href*="order-summary"], a[href*="orderID="]');
        const statuses = [...card.querySelectorAll('.delivery-box__primary-text, .yohtmlc-shipment-status-primaryText, .shipment-top-row .a-text-bold, .js-shipment-info .a-text-bold')].map((el) => clean(el.textContent));
        const asins = [...card.querySelectorAll('a[href*="/dp/"], a[href*="/gp/product/"]')]
          .map((a) => (a.getAttribute('href').match(/\/(?:dp|gp\/product)\/([A-Z0-9]{10})/) || [])[1]).filter(Boolean);
        return { header: clean(header ? header.textContent : ''), text: clean(card.textContent), details: details && details.getAttribute('href'), statuses, asins };
      }),
    };
  });

  const readDetails = () => page.evaluate(() => {
    const clean = (s) => (s || '').replace(/\s+/g, ' ').trim();
    const text = (root, selector) => { const el = root.querySelector(selector); return el ? clean(el.textContent) : null; };
    const STATUS = '[data-component="shipmentStatus"], .od-status-message, .shipment-top-row, .js-shipment-info-container, .delivery-box__primary-text';
    const BOUNDARY = 'body, #orderDetails, [data-component="shipments"], .shipment, .a-box, .a-box-group, [data-component="chargeSummary"]';
    const SELLER = /^(?:販売元?|出品者|sold by|verkauf durch|verkauft von|vendu par|vendido por|venduto da|verkocht door|säljs av|sprzedawca|satıcı)\s*[:：]?\s*(.+)$/i;
    const findSeller = (root) => {
      const merchant = root.querySelector('[data-component="orderedMerchant"]');
      const candidates = merchant ? [merchant] : [...root.querySelectorAll('span, div, td')].filter((el) => SELLER.test(clean(el.textContent)));
      const el = candidates[candidates.length - 1];
      if (!el) {
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          const match = clean(node.textContent).match(SELLER);
          if (match) return match[1].split('|')[0].trim();
        }
        return null;
      }
      const link = el.querySelector('a');
      if (link && clean(link.textContent)) return clean(link.textContent);
      const match = clean(el.textContent).match(SELLER);
      return match ? match[1].split('|')[0].trim() : clean(el.textContent);
    };
    const statusOf = (el) => {
      for (let node = el; node && node !== document.documentElement; node = node.parentElement) {
        const status = node.querySelector(STATUS);
        if (status) {
          const heading = status.querySelector('.a-text-bold, .od-status-message, h3, h4, .a-size-medium');
          return clean((heading || status).textContent);
        }
      }
      return null;
    };
    // A product image belongs to a line when it links to the line's product, or is the only one beside it.
    const photoOf = (root, link) => {
      const images = [...root.querySelectorAll('img')].filter((img) => /\/images\/I\//.test(img.getAttribute('src') || ''));
      const asin = ((link && link.getAttribute('href')) || '').match(/\/(?:dp|gp\/product)\/([A-Z0-9]{10})/)?.[1];
      const image = (asin && images.find((img) => (img.closest('a')?.getAttribute('href') || '').includes(`/${asin}`)))
        || (images.length === 1 ? images[0] : null);
      return image ? image.src : null;
    };
    const markers = document.querySelectorAll('[data-component="itemTitle"]').length
      ? '[data-component="itemTitle"]' : '.yohtmlc-item';
    const lines = [...document.querySelectorAll(markers)].map((marker) => {
      let box = marker;
      while (box.parentElement && !box.parentElement.matches(BOUNDARY) && box.parentElement.querySelectorAll(markers).length === 1) box = box.parentElement;
      const link = marker.matches('a') ? marker : marker.querySelector('a[href*="/dp/"], a[href*="/gp/product/"], a.a-link-normal, a');
      const priceEl = box.querySelector('[data-component="unitPrice"] .a-offscreen') || box.querySelector('[data-component="unitPrice"]')
        || box.querySelector('.a-price .a-offscreen') || box.querySelector('.a-color-price');
      const qtyEl = box.querySelector('.od-item-view-qty, .item-view-qty, .product-image__qty, [data-component="itemQuantity"]');
      return {
        title: clean(link ? link.textContent : marker.textContent),
        href: link && link.getAttribute('href'),
        price: priceEl && clean(priceEl.textContent),
        qty: qtyEl && clean(qtyEl.textContent),
        text: clean(box.textContent),
        seller: findSeller(box),
        status: statusOf(box),
        photo: photoOf(box, link),
      };
    });
    // Amazon Fresh lists its items in a table that states the total of each row.
    for (const row of document.querySelectorAll('.ufpo-item-list-table [id$="-item-grid-row"]')) {
      const link = row.querySelector('a.a-text-normal[href*="/dp/"], a.a-text-normal[href*="/gp/product/"]');
      const qty = text(row, '.a-span1.a-text-center');
      const change = clean(row.querySelector('.ufpo-item-status')?.textContent).match(/(refunded|返金済み?|cancelled|キャンセル済み?)\s*[(（]\s*(\d+)/i);
      lines.push({
        title: clean(link?.textContent), href: link && link.getAttribute('href'), rowTotal: true,
        price: text(row, '[id$="-item-total-price"]'), qty: qty ?? '', text: '', seller: null, photo: photoOf(row, link),
        // A partly refunded or cancelled row still holds a purchase.
        status: change && change[2] === qty ? change[1] + (/^返金/.test(change[1]) ? '済み' : '') : null,
      });
    }
    let summaryRows = [...document.querySelectorAll('[data-component="chargeSummary"] .od-line-item-row, #od-subtotals .a-row, #subtotals-marketplace-table tr, .ufpo-order-summary-list > .a-row')];
    if (!lines.length) {
      // Classic digital order summary: an "items ordered / price" table.
      const header = [...document.querySelectorAll('tr')].find((tr) => !tr.querySelector('tr') && /items ordered|注文した商品|注文商品|bestellte artikel|articles commandés|productos pedidos|articoli ordinati|bestelde artikelen/i.test(clean(tr.textContent))
        && /price|価格|preis|prix|precio|prezzo|prijs/i.test(clean(tr.textContent)));
      if (header) {
        const table = header.closest('table');
        for (const tr of table.querySelectorAll('tr')) {
          if (tr === header || tr.closest('table') !== table || tr.cells.length < 2) continue;
          const first = tr.cells[0];
          const titleEl = first.querySelector('b, a');
          if (!titleEl || !clean(titleEl.textContent) || /[:：]$/.test(clean(first.textContent))) continue;
          const link = first.querySelector('a[href*="/dp/"], a[href*="/gp/product/"]');
          lines.push({ title: clean(titleEl.textContent), href: link && link.getAttribute('href'), price: clean(tr.cells[tr.cells.length - 1].textContent), qty: null, text: clean(tr.textContent), seller: findSeller(first), status: null });
        }
        summaryRows = summaryRows.concat([...document.querySelectorAll('tr')].filter((tr) => tr !== header && /[:：]$/.test(clean(tr.cells[0] ? tr.cells[0].textContent : ''))));
      }
    }
    const summary = [];
    for (const row of summaryRows) {
      const cells = row.matches('tr') ? [...row.cells] : [...row.children];
      if (cells.length < 2 || cells.some((cell) => cell.querySelector('.a-row, tr'))) continue;
      summary.push({ label: clean(cells[0].textContent), value: clean(cells[cells.length - 1].textContent) });
    }
    return {
      id: text(document, '[data-component="orderId"], #orderIdInfo'),
      // Scripts in the page can mention other orders.
      page: clean(document.body ? document.body.innerText : ''),
      url: location.href,
      itemsPage: document.querySelector('a#ufpo-view-item-details')?.getAttribute('href'),
      lines,
      summary,
    };
  });

  // Collect order summaries across every year (and archived orders), newest first.
  const first = await readList();
  if (!first.filter) throw new Error('amazon: order history time filter not found; unknown layout');
  const years = first.filter.values.map((v) => (v.match(/^year-(\d{4})$/) || [])[1]).filter(Boolean).map(Number).sort((a, b) => b - a);
  if (!years.length) throw new Error('amazon: no year filters found; unknown layout');
  const sinceYear = since ? Number(since.slice(0, 4)) : -Infinity;
  const filters = years.filter((y) => y >= sinceYear).map((y) => ({ value: `year-${y}`, ordered: true }));
  if (first.filter.values.includes('archived')) filters.push({ value: 'archived', ordered: false });
  const listBase = new URL(first.filter.action || current, current);
  if (listBase.origin !== origin.origin) throw new Error(`amazon: off-site order history form ${listBase.href}`);

  // A page that arrives incomplete would silently hide orders, so check it against its own year and page number.
  const openList = async (url, filter, number) => {
    for (let attempt = 1; ; attempt++) {
      await go(url);
      const list = await readList();
      const problem = !list.filter ? 'has no time filter'
        : list.filter.selected !== filter ? `shows ${list.filter.selected}`
        : list.last && list.active !== number ? `shows page ${list.active}`
        : list.last && !list.next && list.last !== number ? `has no link to the next of ${list.last} pages`
        : null;
      if (!problem) return list;
      if (attempt === 3) throw new Error(`amazon: order list ${filter} page ${number} ${problem}`);
    }
  };

  const orders = new Map();
  const visited = new Set();
  for (const filter of filters) {
    // New orders appear only in the latest year, so the lists of earlier years can be reused.
    const reusable = filter.ordered && filter !== filters[0];
    const earlier = reusable && progress.savedList(filter.value);
    if (earlier) {
      for (const order of earlier) if (!(since && order.date < since) && !orders.has(order.id)) orders.set(order.id, order);
      progress.list({ found: orders.size, date: earlier.at(-1)?.date });
      continue;
    }
    const listed = [];
    const url = new URL(listBase.pathname, origin);
    url.searchParams.set(first.filter.name, filter.value);
    let next = url.href;
    for (let number = 1; next; number++) {
      if (visited.has(next)) throw new Error(`amazon: pagination loop at ${next}`);
      visited.add(next);
      const list = await openList(next, filter.value, number);
      if (!list.cards.length && list.next) throw new Error(`amazon: no orders parsed on paginated page ${next}`);
      let reachedCutoff = false;
      let reached = null;
      for (const card of list.cards) {
        const id = (card.header.match(ID) || card.text.match(ID) || [])[1];
        if (!id) throw new Error(`amazon: order card without order number on ${next}`);
        const date = fullDate(card.header) || fullDate(card.text);
        if (!date) throw new Error(`amazon: order ${id} without parseable date`);
        if (since && date < since) {
          if (filter.ordered) { reachedCutoff = true; break; }
          continue;
        }
        reached = date;
        const href = card.details && absolute(card.details);
        const fallback = id.startsWith('D')
          ? `/gp/digital/your-account/order-summary.html?orderID=${id}`
          : `/your-orders/order-details?orderID=${id}`;
        const order = { id, date, details: href || new URL(fallback, origin).href, statuses: card.statuses, asins: card.asins };
        listed.push(order);
        if (!orders.has(id)) orders.set(id, order);
      }
      progress.list({ found: orders.size, date: reached });
      next = !reachedCutoff && list.next ? absolute(list.next) : null;
      if (list.next && !next && !reachedCutoff) throw new Error(`amazon: off-site pagination link ${list.next}`);
    }
    if (reusable) progress.saveList(filter.value, listed);
  }

  const TAX = /tax|税|mwst|ust\b|steuer|tva|iva|vat|gst|hst|pst|qst|btw|moms|kdv|ضريبة/i;
  const NOT_TAX = /before tax|税抜|税込|vor steuer|hors taxe|avant taxe|antes de impuesto|sin iva|senza iva|excl|total|合計|summe|gesamt|totale|totaal|totalt|suma|toplam/i;
  const SHIPPING = /配送料|送料|shipping|postage|delivery|versand|livraison|envío|envio|frete|spedizione|verzend|bezorg|frakt|wysyłk|dostaw|kargo/i;
  const PAYMENT = /ポイント|ギフト券|ギフトカード|gift card|reward|points|geschenk|gutschein einlösen|carte cadeau|tarjeta regalo|cheque-presente|buono regalo|cadeaubon|presentkort|karta podarunkowa|hediye/i;
  const SUBTOTAL = /商品の小計|item\(s\) subtotal|items? subtotal|^subtotal|zwischensumme|sous-total|subtotale|subtotaal|delsumma|suma częściowa|ara toplam/i;
  const TOTAL = /合計|請求額|total|summe|gesamt|totale|totaal|totalt|suma|toplam/i;

  progress.list({ total: orders.size });
  for (const order of orders.values()) {
    if (!progress.begin(order.id, order.date)) continue;
    const orderOn = (read) => ((read.id && read.id.match(ID)) || read.page.match(ID) || [])[1];
    let details;
    let shown;
    for (let attempt = 1; attempt <= 3; attempt++) {
      await go(order.details);
      details = await readDetails();
      shown = orderOn(details);
      // Some Amazon Fresh orders only preview their items and list them on a page of their own.
      if (shown === order.id && !details.lines.length && details.itemsPage) {
        await go(details.itemsPage);
        const items = await readDetails();
        // This page may leave out the order number, but then its final address has to name the order.
        shown = orderOn(items) || new URL(items.url).searchParams.get('orderID');
        if (shown === order.id) details.lines = items.lines;
      }
      if (shown === order.id && details.lines.length) break;
    }
    if (!shown || shown !== order.id) throw new Error(`amazon: details page for ${order.id} shows order ${shown || 'none'}`);
    if (!details.lines.length) throw new Error(`amazon: no items parsed for order ${order.id}`);
    const purchased = order.date;
    const orderStatus = order.statuses.length === 1 ? normalizeStatus(order.statuses[0]) : null;

    const seen = new Map();
    const lines = details.lines.map((line, index) => {
      if (!line.title) throw new Error(`amazon: item without title in order ${order.id}`);
      const price = parseMoney(line.price);
      if (!price) throw new Error(`amazon: item "${line.title}" in order ${order.id} has no price`);
      if (price.minor < 0) throw new Error(`amazon: negative price for "${line.title}" in order ${order.id}`);
      let quantity = 1;
      if (line.qty != null) {
        if (!/^\d+$/.test(line.qty)) throw new Error(`amazon: unparseable quantity "${line.qty}" in order ${order.id}`);
        quantity = Number(line.qty);
      } else {
        const match = line.text.match(/(?:数量|qty|quantity|menge|anzahl|quantité|qté|cantidad|quantità|aantal|antal|ilość|adet|quantidade)\s*[:：.]?\s*(\d+)/i);
        if (match) quantity = Number(match[1]);
      }
      if (!(quantity > 0)) throw new Error(`amazon: invalid quantity for "${line.title}" in order ${order.id}`);
      const minor = line.rowTotal ? price.minor : price.minor * quantity;
      const asin = line.href && (line.href.match(/\/(?:dp|gp\/product)\/([A-Z0-9]{10})/) || [])[1];
      const key = asin || `line-${index + 1}`;
      const count = (seen.get(key) || 0) + 1;
      seen.set(key, count);
      const status = normalizeStatus(line.status) || orderStatus;
      const result = {
        reference: `${order.id}:${key}${count > 1 ? `:${count}` : ''}`,
        title: line.title,
        purchased,
        currency: price.currency,
        total: formatMoney(minor, price.currency),
        quantity,
        order_id: order.id,
        minor,
        asin,
      };
      if (line.seller) result.seller = line.seller;
      if (status) result.status = status;
      const photo = photoUrl(line.photo);
      if (photo) result.photo_url = photo;
      if (status === 'delivered') {
        const date = findDate(line.status || order.statuses[0] || '');
        if (date) {
          let delivered = iso(date.y || Number(purchased.slice(0, 4)), date.m, date.d);
          if (delivered && !date.y && delivered < purchased) delivered = iso(Number(purchased.slice(0, 4)) + 1, date.m, date.d);
          if (delivered) result.delivered = delivered;
        }
      }
      return result;
    });

    const parsed = new Set(lines.map((line) => line.asin).filter(Boolean));
    const missing = order.asins.filter((asin) => !parsed.has(asin));
    if (missing.length) throw new Error(`amazon: order ${order.id} details missing items ${missing.join(', ')}`);
    const currency = lines[0].currency;
    if (lines.some((line) => line.currency !== currency)) throw new Error(`amazon: mixed currencies in order ${order.id}`);

    let tax = null;
    let shipping = null;
    let discount = null;
    let subtotal = null;
    let paid = null;
    for (const row of details.summary) {
      const money = parseMoney(row.value);
      if (!money || money.currency !== currency) continue;
      if (/ご請求額|amount charged|grand total/i.test(row.label)) paid = money.minor;
      if (SUBTOTAL.test(row.label)) subtotal = (subtotal || 0) + money.minor;
      else if (TOTAL.test(row.label) && !TAX.test(row.label)) continue;
      else if (money.minor < 0) { if (!PAYMENT.test(row.label)) discount = (discount || 0) - money.minor; }
      else if (TAX.test(row.label) && !NOT_TAX.test(row.label)) tax = (tax || 0) + money.minor;
      else if (SHIPPING.test(row.label)) shipping = (shipping || 0) + money.minor;
    }
    const settled = lines.every((line) => !['cancelled', 'returned', 'refunded'].includes(line.status));
    const sum = lines.reduce((acc, line) => acc + line.minor, 0);
    // Amazon may charge a little more or less than the prices it lists. A missed item or quantity
    // shows as a subtotal that is higher by at least the price of one item.
    const cheapest = Math.min(...lines.map((line) => line.minor / line.quantity));
    // Row totals already include discounts, unlike the subtotal.
    const discounted = details.lines[0].rowTotal ? discount || 0 : 0;
    if (discounted) discount = null;
    if (subtotal != null && settled && subtotal - discounted > sum && subtotal - discounted - sum >= cheapest) {
      throw new Error(`amazon: order ${order.id} item totals ${formatMoney(sum, currency)} differ from subtotal ${formatMoney(subtotal, currency)}`);
    }
    // Order-level charges belong to a line only when the order has exactly one line.
    if (lines.length === 1) {
      if (paid != null) lines[0].paid = formatMoney(paid, currency);
      if (tax != null) lines[0].tax = formatMoney(tax, currency);
      if (shipping != null) lines[0].shipping = formatMoney(shipping, currency);
      if (discount != null) lines[0].discount = formatMoney(discount, currency);
    }
    for (const line of lines) {
      delete line.minor;
      delete line.asin;
      await emit(line, order.details);
    }
    progress.end();
  }
}

// Amazon asks for the password again when a signed-in session appears in headless Chrome.
amazon.visible = true;

// Runs in the page. Only a signed-in order list offers the year filter.
amazon.signedIn = () => !!document.querySelector('select[name="timeFilter"] option[value^="year-"], select[name="orderFilter"] option[value^="year-"], select#time-filter option[value^="year-"], select#orderFilter option[value^="year-"]');
