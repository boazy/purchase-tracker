'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const aliexpress = new Function(readFileSync(path.join(__dirname, '../src/aliexpress.js'), 'utf8') + ';return aliexpress')();
const START = 'https://www.aliexpress.com/p/order/index.html';

// AliExpress renders prices one character per span.
const chars = text => [...text].map(c => `<span>${c}</span>`).join('');

function card({id, date, status, store, items}) {
  const bodies = items.map(item => `
    <div class="order-item-content-body">
      <a class="order-item-content-img" href="//www.aliexpress.com/item/${item.product}.html"></a>
      ${item.title ? `<div class="order-item-content-info">
        <div class="order-item-content-info-name"><a href="//www.aliexpress.com/item/${item.product}.html"><span title="${item.title}">${item.title}</span></a></div>
        <div class="order-item-content-info-number"><div>${chars(item.price)}</div><span class="order-item-content-info-number-quantity">x${item.quantity}</span></div>
      </div>` : ''}
    </div>`).join('');
  return `
  <div class="order-item">
    <div class="order-item-header">
      <div class="order-item-header-status"><span class="order-item-header-status-text">${status}</span></div>
      <div class="order-item-header-right">
        <div class="order-item-header-right-info">
          <div>Order date: ${date}</div>
          <div>Order ID: ${id}<span class="order-item-header-right-copy">Copy</span></div>
        </div>
        <a href="//www.aliexpress.com/p/order/detail.html?orderId=${id}">Order details</a>
      </div>
    </div>
    <div class="order-item-store"><a class="order-item-store-name" href="//www.aliexpress.com/store/1"><span>${store}</span></a></div>
    <div class="order-item-content">${bodies}
      <div class="order-item-content-opt"><span class="order-item-content-opt-price-total">Total:${chars('US $0.00')}</span></div>
    </div>
  </div>`;
}

// The first page holds the given cards; each press of "View orders" appends the next batch, like the live list.
function list(pages) {
  const batches = pages.map(cards => cards.map(card).join(''));
  return `<!doctype html><html><body><div class="order-main"><div class="order-content">${batches[0]}</div>
    ${pages.length > 1 ? '<div class="order-more"><button type="button"><span>View orders</span></button></div>' : ''}
    <script>
      const batches = ${JSON.stringify(batches.slice(1))};
      window.clicks = 0;
      document.querySelector('.order-more button')?.addEventListener('click', () => {
        window.clicks++;
        setTimeout(() => {
          document.querySelector('.order-content').insertAdjacentHTML('beforeend', batches.shift());
          if (!batches.length) document.querySelector('.order-more').remove();
        }, 50);
      });
    </script></div></body></html>`;
}

function detail({id, status, items, summary = []}) {
  const rows = items.map(item => `
    <div class="order-detail-item-content">
      <a class="order-detail-item-content-img" href="//www.aliexpress.com/item/${item.product}.html?spm=a2g0o"${item.background ? ` style="background-image: url('${item.background}')"` : ''}>${item.img ? `<img src="${item.img}">` : ''}</a>
      <div class="order-detail-item-content-info">
        <div class="item-title"><a href="//www.aliexpress.com/item/${item.product}.html?spm=a2g0o">${item.title}</a></div>
        ${item.sku ? `<div class="item-sku-attr">${item.sku}</div>` : ''}
        <div class="item-price">
          <div>${chars(item.price)}</div>${item.original ? `<del class="item-price-origin">${chars(item.original)}</del>` : ''}
          ${item.quantity === undefined ? '' : `<span class="item-price-quantity">x${item.quantity}</span>`}
        </div>
      </div>
    </div>`).join('');
  const prices = summary.map(([label, value]) =>
    `<div class="order-price-item"><span class="left-col">${label}</span><span class="right-col">${chars(value)}</span></div>`).join('');
  return `<!doctype html><html><body><div class="order-detail-main">
    <div class="order-block order-status"><div class="order-status-title">${status}</div></div>
    <div class="order-detail-item">${rows}</div>
    <div class="order-price">${prices}</div>
    <div class="order-detail-info"><div class="order-detail-info-item">Order ID: ${id}</div></div>
  </div></body></html>`;
}

async function run(t, {pages, details, since = null, cookie, saved}) {
  const record = recorder(saved);
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  t.after(() => browser.close());
  const context = await browser.newContext();
  // Fixtures name real image CDN addresses; keep the tests offline.
  await context.route(/^https:\/\/[^/]+\.(?:alicdn|aliexpress-media)\.com\//, route => route.abort());
  if (cookie) await context.addCookies([{name: 'aep_usuc_f', value: cookie, domain: '.aliexpress.com', path: '/'}]);
  const page = await context.newPage();
  await page.setContent(list(pages));
  const visited = [];
  const lines = [];
  const pauses = [];
  const visit = async url => {
    visited.push(url);
    const id = new URL(url).searchParams.get('orderId');
    assert.ok(details[id], `unexpected visit ${url}`);
    if (details[id].blank-- > 0) return page.setContent('<body>Details</body>');
    if (details[id].refused-- > 0) {
      const api = 'https://acs.aliexpress.com/h5/mtop.aliexpress.trade.buyer.order.detail/1.0/';
      await page.route(api, route => route.fulfill({headers: {'access-control-allow-origin': '*'}, contentType: 'application/json',
        body: JSON.stringify({ret: ['FAIL_SYS_USER_VALIDATE', 'RGV587_ERROR::SM::busy']})}));
      await page.setContent('<body>Details</body>');
      return page.evaluate(url => fetch(url).then(r => r.text()), api);
    }
    if (details[id].charged) {
      const api = 'https://acs.aliexpress.com/h5/mtop.aliexpress.trade.buyer.order.detail/1.0/';
      await page.route(api, route => route.fulfill({headers: {'access-control-allow-origin': '*'}, contentType: 'application/json',
        body: JSON.stringify({orderId: id, baseCurrency: 'CNY', total: {currencyCode: details[id].charged}})}));
      await page.evaluate(url => fetch(url).then(r => r.text()), api);
    }
    await page.setContent(detail(details[id]));
  };
  const emit = async line => { lines.push(JSON.parse(JSON.stringify(line))); };
  return {page, visited, lines, pauses, record, result: aliexpress({page, start: START, visit, emit, since, progress: record.progress,
    pause: async ms => { pauses.push(ms); }})};
}

const ORDERS = [
  [
    {id: '8190000000000001', date: 'Dec 20, 2026', status: 'Awaiting delivery', store: 'Gadget Store',
      items: [{product: '1005001', title: 'USB-C cable', price: 'US $3.45', quantity: 2}]},
    {id: '8190000000000002', date: 'Dec 2, 2026', status: 'Completed', store: 'Home Things',
      items: [{product: '1005002'}, {product: '1005003'}, {product: '1005002'}]},
    {id: '8190000000000003', date: 'Nov 28, 2026', status: 'Awaiting payment', store: 'Unpaid Shop',
      items: [{product: '1005009', title: 'Unpaid', price: 'US $1.00', quantity: 1}]},
  ],
  [
    {id: '8190000000000004', date: 'Nov 3, 2026', status: 'Completed', store: 'EU Warehouse',
      items: [{product: '1005004', title: 'Desk lamp', price: '1.234,50 €', quantity: 1}]},
  ],
  [
    {id: '8170000000000005', date: 'Jan 15, 2025', status: 'Closed', store: 'Tel Aviv Direct',
      items: [{product: '1005005', title: 'Phone case', price: '₪12.90', quantity: 3}]},
  ],
];

const DETAILS = {
  '8190000000000001': {id: '8190000000000001', status: 'Awaiting delivery',
    items: [{product: '1005001', title: 'USB-C cable', sku: 'Length: 1m', price: 'US $3.45', original: 'US $6.90', quantity: 2}],
    summary: [['Subtotal', 'US $6.90'], ['Shipping fee', 'US $1.99'], ['Store discount', '-US $0.50'],
      ['Coupon', '-US $1.00'], ['Tax', 'US $0.42'], ['Total', 'US $7.81']]},
  '8190000000000002': {id: '8190000000000002', status: 'Completed',
    items: [
      {product: '1005002', title: 'Storage box', sku: 'Color: Blue', price: 'US $1,204.00', quantity: 1,
        background: 'https://ae-pic-a1.aliexpress-media.com/kf/Sblue.jpg_220x220.jpg'},
      {product: '1005003', title: 'Hooks', price: 'US $0.99', quantity: 10, img: 'https://ae01.alicdn.com/kf/Hhooks.png_120x120.png'},
      {product: '1005002', title: 'Storage box', sku: 'Color: Red', price: 'US $4.00', quantity: 1,
        background: 'https://ae-pic-a1.aliexpress-media.com/kf/Sred.jpg_220x220.jpg'},
    ],
    summary: [['Subtotal', 'US $1,217.90'], ['Shipping', 'US $3.00'], ['Total', 'US $1,220.90']]},
  '8190000000000004': {id: '8190000000000004', status: 'Completed',
    items: [{product: '1005004', title: 'Desk lamp', price: '1.234,50 €', quantity: 1}],
    summary: [['Subtotal', '1.234,50 €'], ['Shipping', 'Free shipping'], ['VAT', '234,56 €'], ['Total', '1.469,06 €']]},
  '8170000000000005': {id: '8170000000000005', status: 'Closed',
    items: [{product: '1005005', title: 'Phone case', price: '₪12.90', quantity: 3}]},
};

test('reads every page and order detail with per-line totals and currencies', async t => {
  const {visited, lines, result} = await run(t, {pages: ORDERS, details: DETAILS});
  await result;
  assert.deepEqual(visited, [
    'https://www.aliexpress.com/p/order/detail.html?orderId=8190000000000001',
    'https://www.aliexpress.com/p/order/detail.html?orderId=8190000000000002',
    'https://www.aliexpress.com/p/order/detail.html?orderId=8190000000000004',
    'https://www.aliexpress.com/p/order/detail.html?orderId=8170000000000005',
  ]);
  assert.deepEqual(lines, [
    {reference: '8190000000000001:1005001', title: 'USB-C cable (Length: 1m)', purchased: '2026-12-20', currency: 'USD',
      total: '6.90', quantity: 2, seller: 'Gadget Store', tax: '0.42', shipping: '1.99', discount: '1.50',
      status: 'Awaiting delivery', order_id: '8190000000000001'},
    {reference: '8190000000000002:1005002', title: 'Storage box (Color: Blue)', purchased: '2026-12-02', currency: 'USD',
      total: '1204.00', quantity: 1, seller: 'Home Things', status: 'Completed', order_id: '8190000000000002',
      photo_url: 'https://ae-pic-a1.aliexpress-media.com/kf/Sblue.jpg_220x220.jpg'},
    {reference: '8190000000000002:1005003', title: 'Hooks', purchased: '2026-12-02', currency: 'USD',
      total: '9.90', quantity: 10, seller: 'Home Things', status: 'Completed', order_id: '8190000000000002',
      photo_url: 'https://ae01.alicdn.com/kf/Hhooks.png_120x120.png'},
    {reference: '8190000000000002:1005002:2', title: 'Storage box (Color: Red)', purchased: '2026-12-02', currency: 'USD',
      total: '4.00', quantity: 1, seller: 'Home Things', status: 'Completed', order_id: '8190000000000002',
      photo_url: 'https://ae-pic-a1.aliexpress-media.com/kf/Sred.jpg_220x220.jpg'},
    {reference: '8190000000000004:1005004', title: 'Desk lamp', purchased: '2026-11-03', currency: 'EUR',
      total: '1234.50', quantity: 1, seller: 'EU Warehouse', tax: '234.56', shipping: '0.00',
      status: 'Completed', order_id: '8190000000000004'},
    {reference: '8170000000000005:1005005', title: 'Phone case', purchased: '2025-01-15', currency: 'ILS',
      total: '38.70', quantity: 3, seller: 'Tel Aviv Direct', status: 'Closed', order_id: '8170000000000005'},
  ]);
});

test('continues an interrupted sync without reading saved orders again', async t => {
  const all = await run(t, {pages: ORDERS, details: DETAILS});
  await all.result;
  const total = all.record.finished().done;
  const resumed = await run(t, {pages: ORDERS, details: DETAILS, saved: all.record.orders().slice(1).map(o => [o.key, []])});
  await resumed.result;
  assert.equal(resumed.visited.length, 1);
  assert.equal(resumed.record.finished().done, total);
});

test('stops paging once the list reaches orders before the cutoff', async t => {
  const {visited, lines, result} = await run(t, {pages: ORDERS, details: DETAILS, since: '2026-12-01'});
  await result;
  assert.deepEqual(lines.map(l => l.reference), ['8190000000000001:1005001', '8190000000000002:1005002',
    '8190000000000002:1005003', '8190000000000002:1005002:2']);
  assert.equal(visited.length, 2);
});

test('resolves a bare dollar sign from the account currency', async t => {
  const pages = [[{id: '8190000000000010', date: '5 Dec 2026', status: 'Completed', store: 'Maple',
    items: [{product: '1005010', title: 'Mitts', price: '$15.00', quantity: 2}]}]];
  const details = {'8190000000000010': {id: '8190000000000010', status: 'Completed',
    items: [{product: '1005010', title: 'Mitts', price: '$15.00', quantity: 2}], summary: [['Shipping', '$2.50']]}};
  const {lines, result} = await run(t, {pages, details, cookie: 'site=glo&c_tp=CAD&region=CA&b_locale=en_US'});
  await result;
  assert.deepEqual(lines.map(({currency, total, shipping, purchased}) => ({currency, total, shipping, purchased})),
    [{currency: 'CAD', total: '30.00', shipping: '2.50', purchased: '2026-12-05'}]);
});

test('takes the currency behind a bare dollar sign from the order data, reloading a blank page', async t => {
  const items = [{product: '1005010', title: 'Mitts', price: '$15.00', quantity: 2}];
  const order = {id: '8190000000000010', status: 'Completed', items};
  const pages = [[{...order, date: '5 Dec 2026', store: 'Maple'}]];
  const {lines, visited, result} = await run(t, {pages, details: {[order.id]: {...order, charged: 'USD', blank: 1}}, cookie: 'site=glo&c_tp=CAD'});
  await result;
  assert.deepEqual(lines.map(({currency, total}) => [currency, total]), [['USD', '30.00']]);
  assert.equal(visited.length, 2);
});

test('waits longer each time the store refuses, then continues', async t => {
  const id = '8190000000000001';
  const {lines, visited, pauses, result} = await run(t, {pages: [ORDERS[0].slice(0, 2)],
    details: {...DETAILS, [id]: {...DETAILS[id], refused: 2}}});
  await result;
  assert.equal(lines.length, 4);
  assert.equal(visited.length, 4);
  assert.deepEqual(pauses, [30000, 60000, 1500]);
});

test('says the store is limiting requests when it keeps refusing', async t => {
  const id = '8190000000000001';
  const {lines, visited, result} = await run(t, {pages: [ORDERS[0].slice(0, 1)],
    details: {[id]: {...DETAILS[id], refused: 9}}});
  await assert.rejects(result, /limiting how many orders/);
  assert.equal(visited.length, 4);
  assert.deepEqual(lines, []);
});

test('rejects a bare dollar sign when the account currency is unknown', async t => {
  const pages = [[{id: '8190000000000011', date: 'Dec 5, 2026', status: 'Completed', store: 'Maple',
    items: [{product: '1005011', title: 'Mitts', price: '$15.00', quantity: 1}]}]];
  const details = {'8190000000000011': {id: '8190000000000011', status: 'Completed',
    items: [{product: '1005011', title: 'Mitts', price: '$15.00', quantity: 1}]}};
  const {lines, result} = await run(t, {pages, details});
  await assert.rejects(result, /Ambiguous AliExpress currency in "\$15\.00"/);
  assert.deepEqual(lines, []);
});

test('formats zero-decimal currencies with thousands separators', async t => {
  const pages = [[{id: '8190000000000012', date: '2026-12-07', status: 'Completed', store: 'Seoul',
    items: [{product: '1005012', title: 'Socks', price: '₩12,500', quantity: 2}]}]];
  const details = {'8190000000000012': {id: '8190000000000012', status: 'Completed',
    items: [{product: '1005012', title: 'Socks', price: '₩12,500', quantity: 2}]}};
  const {lines, result} = await run(t, {pages, details});
  await result;
  assert.deepEqual(lines.map(({currency, total}) => ({currency, total})), [{currency: 'KRW', total: '25000'}]);
});

test('fails on a detail line without a quantity', async t => {
  const pages = [[{id: '8190000000000013', date: 'Dec 8, 2026', status: 'Completed', store: 'S',
    items: [{product: '1005013', title: 'Thing', price: 'US $1.00', quantity: 1}]}]];
  const details = {'8190000000000013': {id: '8190000000000013', status: 'Completed',
    items: [{product: '1005013', title: 'Thing', price: 'US $1.00'}]}};
  const {lines, result} = await run(t, {pages, details});
  await assert.rejects(result, /Incomplete AliExpress order line/);
  assert.deepEqual(lines, []);
});

test('fails on an order card without a recognizable date', async t => {
  const pages = [[{id: '8190000000000014', date: '08/12/2026', status: 'Completed', store: 'S',
    items: [{product: '1005014', title: 'Thing', price: 'US $1.00', quantity: 1}]}]];
  const {result} = await run(t, {pages, details: {}});
  await assert.rejects(result, /Unknown AliExpress order card layout/);
});

test('recognizes a signed-in order list', async t => {
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  let body;
  await page.route('**/*', route => route.fulfill({contentType: 'text/html', body}));
  for (const [html, url, expected] of [
    [list(ORDERS), START, true],
    ['<div class="order-empty">No orders yet</div>', START, true],
    ['<div class="loading"></div>', START, false],
    ['<div class="comet-empty"></div>', 'https://www.aliexpress.com/', false],
  ]) {
    body = html;
    await page.goto(url);
    assert.equal(await page.evaluate(aliexpress.signedIn), expected);
  }
});

test('treats an empty order list as no purchases', async t => {
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent('<div class="order-main"><div class="order-empty">No orders yet</div></div>');
  const lines = [];
  await aliexpress({page, start: START, visit: async () => assert.fail('no visit expected'), emit: async l => lines.push(l), since: null, progress: recorder().progress});
  assert.deepEqual(lines, []);
});
