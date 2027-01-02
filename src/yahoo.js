async function yahoo({ page, start, visit, emit, since, progress }) {
  const HOST = 'odhistory.shopping.yahoo.co.jp';
  const LIST_URL = `https://${HOST}/order-history/list`;
  const DETAILS_PATH = '/order-history/details';
  const MAX_PAGES = 1000;
  // The default list shows roughly the past year; older orders need the period (year) filter.
  const DEFAULT_WINDOW_DAYS = 330;
  const PENDING = /注文受付中/;

  const fail = (message) => {
    throw new Error(`yahoo: ${message}`);
  };
  if (since !== null && since !== undefined && !/^\d{4}-\d{2}-\d{2}$/.test(since)) {
    fail(`invalid since date ${JSON.stringify(since)}`);
  }
  const cutoff = since || null;

  const nfkc = (value) => String(value ?? '').normalize('NFKC').replace(/\s+/g, ' ').trim();

  const isoDay = (y, m, d) => {
    const date = new Date(Date.UTC(y, m - 1, d));
    if (date.getUTCFullYear() !== y || date.getUTCMonth() !== m - 1 || date.getUTCDate() !== d) return null;
    return date.toISOString().slice(0, 10);
  };

  // Order dates are shown as Japan-local days: "2026年12月20日", "2026/12/20 10:15".
  const parseDate = (value, what) => {
    const m = nfkc(value).match(/(\d{4})\s*[年/.-]\s*(\d{1,2})\s*[月/.-]\s*(\d{1,2})/);
    const day = m && isoDay(Number(m[1]), Number(m[2]), Number(m[3]));
    if (!day) fail(`unreadable ${what}: ${JSON.stringify(nfkc(value))}`);
    return day;
  };

  // Whole yen, e.g. "1,980円", "￥1,980", "-300円", "1,980円(税込)".
  const parseYen = (value, what) => {
    const text = nfkc(value);
    if (/^無料$/.test(text)) return 0;
    const numbers = text.replace(/(\d),(?=\d{3})/g, '$1').match(/\d+/g);
    if (!numbers || numbers.length !== 1) fail(`unreadable ${what}: ${JSON.stringify(text)}`);
    return Number(numbers[0]);
  };

  const parseQuantity = (value, what) => {
    const numbers = nfkc(value).match(/\d+/g);
    const quantity = numbers && numbers.length === 1 ? Number(numbers[0]) : 0;
    if (!Number.isSafeInteger(quantity) || quantity < 1) fail(`unreadable ${what}: ${JSON.stringify(nfkc(value))}`);
    return quantity;
  };

  const readList = () =>
    page.evaluate((detailsPath) => {
      const text = (el) => (el ? el.textContent : null);
      const hist = document.getElementById('ordhist');
      const body = document.body ? document.body.innerText || document.body.textContent || '' : '';
      const formOf = (scope) => {
        const form =
          scope.querySelector('.elControl form') ||
          [...scope.querySelectorAll('form')].find((f) => (f.getAttribute('action') || '').includes(detailsPath));
        if (!form) return null;
        const fields = [];
        for (const input of form.querySelectorAll('input[name], select[name], textarea[name]')) {
          if ((input.type === 'checkbox' || input.type === 'radio') && !input.checked) continue;
          if (input.type === 'submit' || input.type === 'button' || input.type === 'file') continue;
          fields.push([input.name, input.value]);
        }
        return {
          action: form.getAttribute('action') ? form.action : new URL(detailsPath, location.href).href,
          method: (form.getAttribute('method') || 'get').toLowerCase(),
          fields,
        };
      };
      const orders = [];
      if (hist) {
        for (const group of hist.querySelectorAll('.elOrderItem')) {
          const date = text(group.querySelector('.elDate'));
          for (const order of group.querySelectorAll('.elItemList')) {
            orders.push({
              date,
              status: text(order.querySelector('.elCurrentStatusText')),
              store: text(order.querySelector('.elStoreInfo .elName')),
              number: text(order.querySelector('.elOrderData')),
              form: formOf(order),
            });
          }
        }
      }
      const looseOrders = hist ? hist.querySelectorAll('.elItemList').length - orders.length : 0;

      const years = [];
      const filter = document.getElementById('ordsea') || document;
      for (const a of filter.querySelectorAll('a[href]')) {
        const m = a.textContent.normalize('NFKC').trim().match(/^(\d{4})\s*年/);
        if (m) years.push({ year: Number(m[1]), url: a.href });
      }
      for (const select of filter.querySelectorAll('select[name]')) {
        const form = select.form;
        if (!form || (form.getAttribute('method') || 'get').toLowerCase() !== 'get') continue;
        for (const option of select.options) {
          const m = option.textContent.normalize('NFKC').trim().match(/^(\d{4})\s*年/);
          if (!m) continue;
          const params = new URLSearchParams();
          for (const el of form.elements) {
            if (!el.name || el.disabled) continue;
            if ((el.type === 'checkbox' || el.type === 'radio') && !el.checked) continue;
            if (el.type === 'submit' || el.type === 'button' || el.type === 'file') continue;
            params.append(el.name, el === select ? option.value : el.value);
          }
          const url = new URL(form.getAttribute('action') ? form.action : location.href);
          url.search = params.toString();
          years.push({ year: Number(m[1]), url: url.href });
        }
      }

      const next = document.querySelector('a.elNext[href], .elNext a[href]');
      return {
        host: location.hostname,
        hasHist: !!hist,
        loginRequired: /ログインが必要です/.test(body),
        empty: /注文(履歴)?(は|が)(ありません|見つかりません)/.test(body),
        orders,
        looseOrders,
        years,
        next: next ? next.href : null,
      };
    }, DETAILS_PATH);

  const readDetails = (form) =>
    page.evaluate(async (form) => {
      const url = new URL(form.action, location.href);
      if (url.protocol !== 'https:' || url.hostname !== location.hostname) return { error: `unexpected details URL ${url.origin}` };
      const params = new URLSearchParams(form.fields);
      let response;
      try {
        if (form.method === 'post') {
          response = await fetch(url.href, {
            method: 'POST',
            credentials: 'same-origin',
            headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
            body: params.toString(),
          });
        } else {
          url.search = params.toString();
          response = await fetch(url.href, { credentials: 'same-origin' });
        }
      } catch {
        // A redirect to the login host is cross-origin, so it surfaces as a network failure too.
        return { unreachable: true };
      }
      if (new URL(response.url).hostname !== location.hostname) return { auth: true };
      if (!response.ok) return { error: `HTTP ${response.status}` };
      const doc = new DOMParser().parseFromString(await response.text(), 'text/html');
      const text = (el) => (el ? el.textContent : null);
      const items = doc.getElementById('orddtl');
      if (!doc.getElementById('shpMain') || !items) {
        const body = doc.body ? doc.body.textContent : '';
        return /ログインが必要です/.test(body) ? { auth: true } : { error: 'unrecognized order details layout' };
      }
      const list = items.querySelector('.elList');
      return {
        date: text(doc.querySelector('#ordov .elOrderDate .elDetail')),
        number: text(doc.querySelector('#ordov .elOrderNumber .elOrderList')),
        lines: [...(list ? list.querySelectorAll('.elDetail') : [])].map((el) => ({
          name: text(el.querySelector('.elName')),
          price: text(el.querySelector('.elInfo .elPrice')),
          quantity: text(el.querySelector('.elInfo .elNum')),
          photo: (() => {
            const src = el.querySelector('.elImage img')?.getAttribute('src');
            const photo = src && URL.canParse(src, response.url) ? new URL(src, response.url) : null;
            return photo && photo.protocol === 'https:' ? photo.href : null;
          })(),
        })),
        amounts: [...doc.querySelectorAll('.mdOrderReceipt .elTotalAmount .elList > li')].map((li) => ({
          label: text(li.querySelector('dt')),
          value: text(li.querySelector('dd')),
          sum: li.classList.contains('elSum'),
        })),
      };
    }, form);

  // From time to time Yahoo sends a details request through its login host to renew the session.
  // Only a page load can follow that; afterwards background requests work again.
  const renewSession = async (form) => {
    await Promise.all([
      page.waitForNavigation({ waitUntil: 'domcontentloaded', timeout: 45000 }),
      page.evaluate(({ action, method, fields }) => {
        const copy = document.createElement('form');
        copy.action = action;
        copy.method = method;
        for (const [name, value] of fields) {
          const input = document.createElement('input');
          input.type = 'hidden';
          input.name = name;
          input.value = value;
          copy.append(input);
        }
        document.body.append(copy);
        // A field named "submit" would hide the form's own method.
        HTMLFormElement.prototype.submit.call(copy);
      }, form),
    ]);
    if (new URL(page.url()).hostname !== HOST) throw new Error('Store authentication required');
  };

  const field = (form, name) => {
    const hit = form.fields.find(([key]) => key === name);
    return hit ? nfkc(hit[1]) : '';
  };

  const seen = new Set();

  const record = async (order, listDate) => {
    const oid = field(order.form, 'oid');
    if (!oid) fail(`order ${nfkc(order.number) || '(unnumbered)'} has no order id in its details form`);
    if (seen.has(oid)) return true;
    seen.add(oid);
    if (!progress.begin(oid, listDate)) return true;

    await page.waitForTimeout(150);
    let details = await readDetails(order.form);
    if (details.unreachable) {
      await renewSession(order.form);
      details = await readDetails(order.form);
    }
    if (details.auth) throw new Error('Store authentication required');
    if (details.unreachable) fail(`order ${oid}: details request failed`);
    if (details.error) fail(`order ${oid}: ${details.error}`);

    const number = nfkc(details.number);
    const listed = nfkc(order.number);
    if (number && listed && number !== listed) fail(`order ${oid} details show order ${number} instead of ${listed}`);
    const purchased = details.date ? parseDate(details.date, `date of order ${oid}`) : listDate;
    if (!purchased) fail(`order ${oid} has no order date`);
    if (cutoff !== null && purchased < cutoff) return false;

    if (!details.lines.length) fail(`order ${oid} has no item lines`);
    const lines = details.lines.map((line, i) => {
      const title = nfkc(line.name);
      if (!title) fail(`order ${oid} line ${i + 1} has no title`);
      if (line.price === null) fail(`order ${oid} line ${i + 1} has no price`);
      if (line.quantity === null) fail(`order ${oid} line ${i + 1} has no quantity`);
      const price = parseYen(line.price, `price of order ${oid} line ${i + 1}`);
      const quantity = parseQuantity(line.quantity, `quantity of order ${oid} line ${i + 1}`);
      return { title, quantity, total: price * quantity, photo: line.photo };
    });

    let subtotal = null;
    let shipping = null;
    let discount = 0;
    for (const amount of details.amounts) {
      const label = nfkc(amount.label);
      if (amount.sum || amount.value === null) continue;
      if (/商品合計|小計/.test(label)) subtotal = parseYen(amount.value, `subtotal of order ${oid}`);
      else if (/送料/.test(label)) shipping = (shipping || 0) + parseYen(amount.value, `shipping of order ${oid}`);
      else if (/クーポン|値引|割引/.test(label)) discount += parseYen(amount.value, `discount of order ${oid}`);
    }
    const itemsTotal = lines.reduce((sum, line) => sum + line.total, 0);
    if (subtotal !== null && subtotal !== itemsTotal) {
      fail(`order ${oid} item lines total ${itemsTotal} but the order subtotal is ${subtotal}`);
    }

    const seller = nfkc(order.store);
    const status = nfkc(order.status);
    for (const [i, line] of lines.entries()) {
      const out = {
        reference: `${oid}#${i + 1}`,
        title: line.title,
        purchased,
        currency: 'JPY',
        total: String(line.total),
        quantity: line.quantity,
        order_id: oid,
      };
      if (seller) out.seller = seller;
      if (status) out.status = status;
      if (line.photo) out.photo_url = line.photo;
      // Shipping and coupons are charged per order; attribute them only when the order has one line.
      if (lines.length === 1) {
        if (shipping !== null) out.shipping = String(shipping);
        if (discount) out.discount = String(discount);
      }
      // POST-only details cannot be bookmarked. Link to authenticated history instead.
      const link = new URL(order.form.method === 'post' ? LIST_URL : order.form.action, LIST_URL);
      if (order.form.method !== 'post') link.search = new URLSearchParams(order.form.fields).toString();
      await emit(out, link.href);
    }
    progress.end();
    return true;
  };

  const scan = async (first) => {
    let state = first;
    for (let pageNumber = 1; ; pageNumber++) {
      if (pageNumber > MAX_PAGES) fail('too many order history pages');
      if (!state) state = await readList();
      if (state.host !== HOST) fail(`unexpected order history host ${state.host}`);
      if (!state.hasHist) {
        if (state.loginRequired) throw new Error('Store authentication required');
        if (state.empty) return;
        fail('unrecognized order history layout');
      }
      if (state.looseOrders) fail('order history contains orders outside a dated group');

      let reachedCutoff = false;
      for (const order of state.orders) {
        const listDate = order.date === null ? null : parseDate(order.date, 'order history date');
        if (cutoff !== null && listDate !== null && listDate < cutoff) {
          reachedCutoff = true;
          continue;
        }
        if (!order.form) {
          // The store has not accepted the order yet, so details are unavailable; a later sync revisits it.
          if (PENDING.test(nfkc(order.status))) continue;
          fail(`order ${nfkc(order.number) || '(unnumbered)'} has no details link`);
        }
        if (!(await record(order, listDate))) reachedCutoff = true;
      }
      if (reachedCutoff || !state.next) return;
      await visit(state.next);
      state = null;
    }
  };

  const current = new URL(page.url());
  if (current.hostname !== HOST || !/^\/order-history\/list\/?$/.test(current.pathname) || current.search) {
    await visit(LIST_URL);
  }
  const first = await readList();
  const years = first.years;
  // Yahoo shows no order count, so the oldest year offered bounds how far back there is to go.
  if (years.length) progress.list({ oldest: `${Math.min(...years.map(({ year }) => year))}-01-01` });
  await scan(first);

  const jstToday = new Date(Date.now() + 9 * 3600 * 1000);
  const windowStart = new Date(jstToday.getTime() - DEFAULT_WINDOW_DAYS * 86400 * 1000).toISOString().slice(0, 10);
  if (cutoff !== null && cutoff >= windowStart) return;
  if (!years.length) fail('order period filter not found; cannot read orders older than one year');
  const minYear = cutoff === null ? 0 : Number(cutoff.slice(0, 4));
  const byYear = new Map();
  for (const { year, url } of years) if (year >= minYear && !byYear.has(year)) byYear.set(year, url);
  for (const year of [...byYear.keys()].sort((a, b) => b - a)) {
    await visit(byYear.get(year));
    await scan(null);
  }
}

// Runs in the page. The signed-out page has the same URL and title, but no order history.
yahoo.signedIn = () => {
  const body = document.body.innerText;
  return !/ログインが必要です/.test(body)
    && (!!document.getElementById('ordhist') || /注文(履歴)?(は|が)(ありません|見つかりません)/.test(body));
};
