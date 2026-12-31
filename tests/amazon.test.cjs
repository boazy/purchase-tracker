const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const amazon = new Function(`${readFileSync(path.join(__dirname, '../src/amazon.js'), 'utf8')};return amazon`)();

let browser;
let page;
test.before(async () => {
  browser = await chromium.launch({ channel: 'chrome', headless: true });
  page = await browser.newPage();
  // Fixtures name real image CDN addresses; keep the tests offline.
  await page.route(/^https:\/\/m\.media-amazon\.com\//, (route) => route.abort());
});
test.after(async () => {
  await browser.close();
});

const listPage = ({ years, archived = false, cards = [], next = null, action = '/your-orders/orders', name = 'timeFilter' }) => `
<html><body><div id="a-page">
<form action="${action}" method="get">
  <select name="${name}" id="time-filter">
    <option value="last30">last 30 days</option><option value="months-3" selected>past 3 months</option>
    ${years.map((y) => `<option value="year-${y}">${y}</option>`).join('')}
    ${archived ? '<option value="archived">archived</option>' : ''}
  </select>
</form>
<div class="your-orders-content-container">${cards.join('')}</div>
${next === null ? '' : `<ul class="a-pagination"><li class="a-normal"><a href="#">1</a></li>${next ? `<li class="a-last"><a href="${next}">Next</a></li>` : '<li class="a-disabled a-last">Next</li>'}</ul>`}
</div></body></html>`;

const card = ({ id, placed, total, details, asins = [], status = '', labels = ['注文日', '合計', '注文番号'] }) => `
<div class="order-card js-order-card">
  <div class="a-box-group">
    <div class="a-box order-header"><div class="a-box-inner">
      <ul class="a-unordered-list">
        <li class="order-header__header-list-item"><span class="a-text-caps">${labels[0]}</span> <span class="a-size-base">${placed}</span></li>
        <li class="order-header__header-list-item"><span class="a-text-caps">${labels[1]}</span> <span class="a-size-base">${total}</span></li>
      </ul>
      <div class="yohtmlc-order-id"><span class="a-text-caps">${labels[2]}</span> <span dir="ltr">${id}</span></div>
      ${details ? `<a class="a-link-normal" href="${details}">details</a>` : ''}
    </div></div>
    <div class="a-box delivery-box"><div class="a-box-inner">
      ${status ? `<span class="delivery-box__primary-text a-text-bold">${status}</span>` : ''}
      ${asins.map((a) => `<div class="yohtmlc-product-title"><a class="a-link-normal" href="/dp/${a}?ref=ppx">Product ${a}</a></div>`).join('')}
    </div></div>
  </div>
</div>`;

const item = ({ asin, title, price, qty, seller, photo }) => `
<div class="a-fixed-left-grid"><div class="a-fixed-left-grid-inner">
  <div class="a-fixed-left-grid-col a-col-left"><div data-component="itemImage"><a href="/dp/${asin}"><img alt=""${photo ? ` src="${photo}"` : ''}></a>
    ${qty ? `<span class="od-item-view-qty"><span>${qty}</span></span>` : ''}</div></div>
  <div class="a-fixed-left-grid-col a-col-right">
    <div data-component="itemTitle"><a class="a-link-normal" href="/dp/${asin}?ref_=od">${title}</a></div>
    ${seller ? `<div data-component="orderedMerchant"><span>${seller.label} <a href="/gp/help/seller">${seller.name}</a></span></div>` : ''}
    <div data-component="unitPrice"><span class="a-price"><span class="a-offscreen">${price}</span><span aria-hidden="true">${price}</span></span></div>
    <div data-component="buyItAgain"><a href="/gp/buyagain">again</a></div>
  </div>
</div></div>`;

const detailsPage = ({ id, date, shipments, summary }) => `
<html><body><div id="orderDetails">
  <div data-component="orderDate"><span>${date}</span></div>
  <div data-component="orderId"><span>${id}</span></div>
  <div data-component="shipments">
    ${shipments.map((s) => `<div class="a-box"><div class="a-box-inner">
      <div data-component="shipmentStatus"><h4 class="od-status-message"><span class="a-text-bold">${s.status}</span></h4></div>
      <div data-component="purchasedItems">${s.items.map(item).join('')}</div>
    </div></div>`).join('')}
  </div>
  <div data-component="chargeSummary"><div class="a-box"><div class="a-box-inner">
    ${summary.map(([label, value]) => `<div class="od-line-item-row"><div class="od-line-item-row-label"><span>${label}</span></div><div class="od-line-item-row-content"><span>${value}</span></div></div>`).join('')}
  </div></div></div>
</div></body></html>`;

async function run({ start, pages, since = null, saved, lists, changes = {} }) {
  const visited = [];
  const record = recorder(saved, lists);
  const emitted = [];
  const show = async (url) => {
    const html = pages[url];
    if (html === undefined) throw new Error(`unexpected visit ${url}`);
    await page.setContent(html);
    // Real pages select the requested filter and number their pages.
    const query = new URL(url).searchParams;
    await page.evaluate(({ filter, number }) => {
      const select = document.querySelector('select');
      if (select && filter) select.value = filter;
      const first = document.querySelector('.a-pagination .a-normal');
      if (!first) return;
      const more = document.querySelector('.a-last a') ? 1 : 0;
      const numbers = Array.from({ length: number + more }, (_, i) => `<li class="${i + 1 === number ? 'a-selected' : 'a-normal'}">${i + 1}</li>`);
      first.outerHTML = numbers.join('');
    }, { filter: query.get('timeFilter') ?? query.get('orderFilter'), number: Number(query.get('startIndex') ?? 0) / 10 + 1 });
    const change = changes[url]?.shift();
    if (change) await page.evaluate(change);
  };
  await show(start);
  await amazon({
    progress: record.progress,
    page,
    start,
    since,
    visit: async (url) => { visited.push(url); await show(url); },
    emit: async (line, url) => {
      assert.equal(new URL(url).searchParams.get('orderID'),line.order_id);
      emitted.push(line);
    },
  });
  return { visited, emitted, orders: record.orders(), lists: record.lists(), status: record.finished() };
}

const JP = 'https://www.amazon.co.jp';
const JP_YEARS = [2024, 2023, 2022];

test('Amazon Japan: years, pagination, cutoff, archived orders, and details', async () => {
  const pages = {
    [`${JP}/your-orders/orders`]: listPage({ years: JP_YEARS, archived: true, cards: [] }),
    [`${JP}/your-orders/orders?timeFilter=year-2024`]: listPage({
      years: JP_YEARS, archived: true, next: '/your-orders/orders?timeFilter=year-2024&startIndex=10&ref_=ppx_yo2ov_dt_b_pagination_1_2',
      cards: [
        card({ id: '249-1111111-1111111', placed: '2024年11月20日', total: '￥6,540', details: '/your-orders/order-details?orderID=249-1111111-1111111&ref=ppx', asins: ['B0AAAAAAA1', 'B0AAAAAAA2'], status: '配達済み 11月22日' }),
        card({ id: '249-2222222-2222222', placed: '2024年3月5日', total: '￥2,610', details: '/gp/your-account/order-details?orderID=249-2222222-2222222', asins: ['B0BBBBBBB1'], status: '配達済み 3月7日' }),
      ],
    }),
    [`${JP}/your-orders/orders?timeFilter=year-2024&startIndex=10&ref_=ppx_yo2ov_dt_b_pagination_1_2`]: listPage({
      years: JP_YEARS, archived: true, next: '',
      cards: [card({ id: '249-3333333-3333333', placed: '2024年1月10日', total: '￥0', details: '/your-orders/order-details?orderID=249-3333333-3333333', status: 'キャンセル済み' })],
    }),
    [`${JP}/your-orders/orders?timeFilter=year-2023`]: listPage({
      years: JP_YEARS, archived: true, next: '/your-orders/orders?timeFilter=year-2023&startIndex=10',
      cards: [
        card({ id: '249-4444444-4444444', placed: '2023年12月30日', total: '￥980', details: '/your-orders/order-details?orderID=249-4444444-4444444', status: '配達済み 1月2日' }),
        card({ id: '249-5555555-5555555', placed: '2023年5月1日', total: '￥100', details: '/your-orders/order-details?orderID=249-5555555-5555555' }),
      ],
    }),
    [`${JP}/your-orders/orders?timeFilter=archived`]: listPage({
      years: JP_YEARS, archived: true,
      cards: [
        card({ id: '249-6666666-6666666', placed: '2021年2月2日', total: '￥500', details: '/your-orders/order-details?orderID=249-6666666-6666666' }),
        card({ id: '249-7777777-7777777', placed: '2023年7月1日', total: '￥1,500', details: '/your-orders/order-details?orderID=249-7777777-7777777' }),
      ],
    }),
    [`${JP}/your-orders/order-details?orderID=249-1111111-1111111&ref=ppx`]: detailsPage({
      id: '249-1111111-1111111', date: '2024年11月20日',
      shipments: [{ status: '配達済み 11月22日', items: [
        { asin: 'B0AAAAAAA1', title: 'USB-C ケーブル 2m', price: '￥1,280', qty: '2', seller: { label: '販売:', name: 'Amazon.co.jp' },
          photo: 'https://m.media-amazon.com/images/W/MEDIAX_1306696-T4/images/I/71JWlepEHZL._SS284_.jpg' },
        { asin: 'B0AAAAAAA2', title: 'モバイルバッテリー', price: '￥3,980', seller: { label: '販売:', name: 'アンカー・ジャパン' } },
      ] }],
      summary: [['商品の小計:', '￥6,540'], ['配送料・手数料:', '￥0'], ['注文合計:', '￥6,540'], ['ご請求額:', '￥6,540']],
    }),
    [`${JP}/gp/your-account/order-details?orderID=249-2222222-2222222`]: detailsPage({
      id: '249-2222222-2222222', date: '2024年3月5日',
      shipments: [{ status: '配達済み 2024/03/07', items: [{ asin: 'B0BBBBBBB1', title: 'コーヒー豆 500g', price: '￥2,500', seller: { label: '販売:', name: '珈琲問屋' },
        photo: 'https://m.media-amazon.com/images/I/41Cv2qfh3sL._AC_SX90_.png' }] }],
      summary: [['商品の小計:', '￥2,500'], ['配送料・手数料:', '￥410'], ['クーポン割引:', '-￥200'], ['Amazonポイント:', '-￥100'], ['注文合計:', '￥2,710'], ['ご請求額:', '￥2,610']],
    }),
    [`${JP}/your-orders/order-details?orderID=249-3333333-3333333`]: detailsPage({
      id: '249-3333333-3333333', date: '2024年1月10日',
      shipments: [{ status: 'キャンセル済み', items: [{ asin: 'B0CCCCCCC1', title: 'キャンセルした商品', price: '￥1,000' }] }],
      summary: [['商品の小計:', '￥0'], ['注文合計:', '￥0']],
    }),
    [`${JP}/your-orders/order-details?orderID=249-4444444-4444444`]: detailsPage({
      id: '249-4444444-4444444', date: '2023年12月30日',
      shipments: [{ status: '配達済み 1月2日', items: [{ asin: 'B0DDDDDDD1', title: '年末の買い物', price: '￥980' }] }],
      summary: [['商品の小計:', '￥980']],
    }),
    [`${JP}/your-orders/order-details?orderID=249-7777777-7777777`]: detailsPage({
      id: '249-7777777-7777777', date: '2023年7月1日',
      shipments: [{ status: '', items: [{ asin: 'B0FFFFFFF1', title: 'アーカイブ済みの商品', price: '￥1,500' }] }],
      summary: [['商品の小計:', '￥1,500']],
    }),
  };
  const { visited, emitted } = await run({ start: `${JP}/your-orders/orders`, pages, since: '2023-06-01' });

  assert.ok(!visited.some((url) => url.includes('year-2022')), 'years before the cutoff are skipped');
  assert.ok(!visited.some((url) => url.includes('year-2023&startIndex')), 'pagination stops at the cutoff');
  assert.ok(!visited.some((url) => url.includes('5555555') || url.includes('6666666')), 'orders before the cutoff are not opened');
  assert.deepEqual(emitted, [
    { reference: '249-1111111-1111111:B0AAAAAAA1', title: 'USB-C ケーブル 2m', purchased: '2024-11-20', currency: 'JPY', total: '2560', quantity: 2, order_id: '249-1111111-1111111', seller: 'Amazon.co.jp', status: 'delivered', delivered: '2024-11-22',
      photo_url: 'https://m.media-amazon.com/images/I/71JWlepEHZL._SL256_.jpg' },
    { reference: '249-1111111-1111111:B0AAAAAAA2', title: 'モバイルバッテリー', purchased: '2024-11-20', currency: 'JPY', total: '3980', quantity: 1, order_id: '249-1111111-1111111', seller: 'アンカー・ジャパン', status: 'delivered', delivered: '2024-11-22' },
    { reference: '249-2222222-2222222:B0BBBBBBB1', title: 'コーヒー豆 500g', purchased: '2024-03-05', currency: 'JPY', total: '2500', quantity: 1, order_id: '249-2222222-2222222', seller: '珈琲問屋', status: 'delivered', delivered: '2024-03-07',
      photo_url: 'https://m.media-amazon.com/images/I/41Cv2qfh3sL._SL256_.png', shipping: '410', discount: '200', paid: '2610' },
    { reference: '249-3333333-3333333:B0CCCCCCC1', title: 'キャンセルした商品', purchased: '2024-01-10', currency: 'JPY', total: '1000', quantity: 1, order_id: '249-3333333-3333333', status: 'cancelled' },
    { reference: '249-4444444-4444444:B0DDDDDDD1', title: '年末の買い物', purchased: '2023-12-30', currency: 'JPY', total: '980', quantity: 1, order_id: '249-4444444-4444444', status: 'delivered', delivered: '2024-01-02' },
    { reference: '249-7777777-7777777:B0FFFFFFF1', title: 'アーカイブ済みの商品', purchased: '2023-07-01', currency: 'JPY', total: '1500', quantity: 1, order_id: '249-7777777-7777777' },
  ]);
});

const US = 'https://www.amazon.com';
const legacyDetails = `
<html><body><div id="orderDetails">
  <div class="a-row"><span class="order-date-invoice-item">Ordered on March 5, 2024</span>
  <span class="order-date-invoice-item">Order# <bdi dir="ltr">112-1234567-7654321</bdi></span></div>
  <div class="a-box shipment"><div class="a-box-inner">
    <div class="a-row shipment-top-row"><span class="a-size-medium a-color-base a-text-bold">Delivered Mar 8, 2024</span></div>
    <div class="a-fixed-left-grid"><div class="a-fixed-left-grid-inner">
      <div class="a-fixed-left-grid-col a-col-left"><div class="item-view-left-col-inner"><a href="/gp/product/B0US000001/"><img alt=""></a><span class="item-view-qty">3</span></div></div>
      <div class="a-fixed-left-grid-col yohtmlc-item a-col-right">
        <div class="a-row"><a class="a-link-normal" href="/gp/product/B0US000001/ref=od_aui_detailpages00">AA Batteries, 24 Count</a></div>
        <div class="a-row"><span class="a-size-small a-color-secondary">Sold by: <a class="a-link-normal" href="/gp/aag/main">Battery Depot</a></span></div>
        <div class="a-row"><span class="a-size-small a-color-price">$12.99</span></div>
      </div>
    </div></div>
  </div></div>
  <div id="od-subtotals">
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span>Item(s) Subtotal:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span>$38.97</span></div></div>
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span>Shipping &amp; Handling:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span>$5.99</span></div></div>
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span>Free Shipping:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span>-$5.99</span></div></div>
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span>Total before tax:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span>$38.97</span></div></div>
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span>Estimated tax to be collected:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span>$3.12</span></div></div>
    <div class="a-row"><div class="a-column a-span7 a-text-left"><span class="a-text-bold">Grand Total:</span></div><div class="a-column a-span5 a-text-right a-span-last"><span class="a-text-bold">$42.09</span></div></div>
  </div>
</div></body></html>`;
const digitalSummary = `
<html><body>
<table class="sample"><tr><td>
  <b>Digital Order: April 2, 2024</b><br>Amazon.com order number: D01-7654321-1234567
  <table border="0" cellpadding="0" cellspacing="0" width="100%">
    <tr><td><b>Items Ordered</b></td><td align="right"><b>Price</b></td></tr>
    <tr><td><b>The Pragmatic Programmer</b><br>By: David Thomas<br>Sold By: Amazon.com Services LLC<br><a href="/dp/B07VRS84D1">view</a></td><td align="right">$9.99</td></tr>
    <tr><td><b>A Short Story Collection</b><br>Sold By: Amazon.com Services LLC</td><td align="right">$2.49</td></tr>
    <tr><td align="right">Item(s) Subtotal:</td><td align="right">$12.48</td></tr>
    <tr><td align="right">Tax Collected:</td><td align="right">$0.87</td></tr>
    <tr><td align="right"><b>Grand Total:</b></td><td align="right"><b>$13.35</b></td></tr>
  </table>
</td></tr></table>
</body></html>`;

test('Amazon.com: legacy order details and digital order summaries', async () => {
  const en = ['Order placed', 'Total', 'Order #'];
  const pages = {
    [`${US}/gp/your-account/order-history`]: listPage({ years: [2024], action: '/gp/your-account/order-history', name: 'orderFilter' }),
    [`${US}/gp/your-account/order-history?orderFilter=year-2024`]: listPage({
      years: [2024], action: '/gp/your-account/order-history', name: 'orderFilter',
      cards: [
        card({ id: 'D01-7654321-1234567', placed: 'April 2, 2024', total: '$13.35', labels: en }),
        card({ id: '112-1234567-7654321', placed: 'March 5, 2024', total: '$42.09', labels: en, details: '/gp/your-account/order-details?ie=UTF8&orderID=112-1234567-7654321', asins: ['B0US000001'], status: 'Delivered March 8' }),
      ],
    }),
    [`${US}/gp/digital/your-account/order-summary.html?orderID=D01-7654321-1234567`]: digitalSummary,
    [`${US}/gp/your-account/order-details?ie=UTF8&orderID=112-1234567-7654321`]: legacyDetails,
  };
  const { emitted } = await run({ start: `${US}/gp/your-account/order-history`, pages });
  assert.deepEqual(emitted, [
    { reference: 'D01-7654321-1234567:B07VRS84D1', title: 'The Pragmatic Programmer', purchased: '2024-04-02', currency: 'USD', total: '9.99', quantity: 1, order_id: 'D01-7654321-1234567', seller: 'Amazon.com Services LLC' },
    { reference: 'D01-7654321-1234567:line-2', title: 'A Short Story Collection', purchased: '2024-04-02', currency: 'USD', total: '2.49', quantity: 1, order_id: 'D01-7654321-1234567', seller: 'Amazon.com Services LLC' },
    { reference: '112-1234567-7654321:B0US000001', title: 'AA Batteries, 24 Count', purchased: '2024-03-05', currency: 'USD', total: '38.97', quantity: 3, order_id: '112-1234567-7654321', seller: 'Battery Depot', status: 'delivered', delivered: '2024-03-08', tax: '3.12', shipping: '5.99', discount: '5.99', paid: '42.09' },
  ]);
});

const DE = 'https://www.amazon.de';
test('Amazon.de: European dates, decimal commas and euro amounts', async () => {
  const de = ['Bestellung aufgegeben', 'Summe', 'Bestellnr.'];
  const pages = {
    [`${DE}/your-orders/orders?timeFilter=months-3`]: listPage({ years: [2024], cards: [] }),
    [`${DE}/your-orders/orders?timeFilter=year-2024`]: listPage({
      years: [2024],
      cards: [card({ id: '303-1234567-1234567', placed: '5. März 2024', total: '2.479,12 €', labels: de, details: '/your-orders/order-details?orderID=303-1234567-1234567', asins: ['B0DE000001'], status: 'Zugestellt am 7. März' })],
    }),
    [`${DE}/your-orders/order-details?orderID=303-1234567-1234567`]: detailsPage({
      id: '303-1234567-1234567', date: '5. März 2024',
      shipments: [{ status: 'Zugestellt am 7. März', items: [{ asin: 'B0DE000001', title: 'Kaffeevollautomat', price: '1.234,56 €', qty: '2', seller: { label: 'Verkauf durch:', name: 'Amazon EU S.à r.l.' } }] }],
      summary: [['Zwischensumme:', '2.469,12 €'], ['Verpackung &amp; Versand:', '9,99 €'], ['Gesamtsumme:', '2.479,11 €'], ['Enthaltene USt.:', '395,10 €']],
    }),
  };
  const { emitted } = await run({ start: `${DE}/your-orders/orders?timeFilter=months-3`, pages });
  assert.deepEqual(emitted, [
    { reference: '303-1234567-1234567:B0DE000001', title: 'Kaffeevollautomat', purchased: '2024-03-05', currency: 'EUR', total: '2469.12', quantity: 2, order_id: '303-1234567-1234567', seller: 'Amazon EU S.à r.l.', status: 'delivered', delivered: '2024-03-07', tax: '395.10', shipping: '9.99' },
  ]);
});

const ZA = 'https://www.amazon.co.za';
test('Amazon.co.za: rand amounts', async () => {
  const pages = {
    [`${ZA}/your-orders/orders`]: listPage({ years: [2025] }),
    [`${ZA}/your-orders/orders?timeFilter=year-2025`]: listPage({
      years: [2025],
      cards: [card({ id: '404-1234567-1234567', placed: '14 February 2025', total: 'R1,349.00', labels: ['Order placed', 'Total', 'Order #'], details: '/your-orders/order-details?orderID=404-1234567-1234567', asins: ['B0ZA000001'] })],
    }),
    [`${ZA}/your-orders/order-details?orderID=404-1234567-1234567`]: detailsPage({
      id: '404-1234567-1234567', date: '14 February 2025',
      shipments: [{ status: 'Delivered 18 February', items: [{ asin: 'B0ZA000001', title: 'Hiking Backpack', price: 'R1,299.00' }] }],
      summary: [['Item(s) Subtotal:', 'R1,299.00'], ['Shipping:', 'R50.00'], ['Order Total:', 'R1,349.00']],
    }),
  };
  const { emitted } = await run({ start: `${ZA}/your-orders/orders`, pages });
  const resumed = await run({ start: `${ZA}/your-orders/orders`, pages, saved: [[emitted[0].order_id, []]] });
  assert.deepEqual(resumed.orders, []);
  assert.equal(resumed.status.resumed, 1);
  assert.deepEqual(emitted, [
    { reference: '404-1234567-1234567:B0ZA000001', title: 'Hiking Backpack', purchased: '2025-02-14', currency: 'ZAR', total: '1299.00', quantity: 1, order_id: '404-1234567-1234567', status: 'delivered', delivered: '2025-02-18', shipping: '50.00' },
  ]);
});

test('reuses the finished lists of earlier years but always lists the latest one', async () => {
  const start = `${JP}/your-orders/orders`;
  const years = [2024, 2023, 2022];
  const id = (year) => `249-0000000-000${year}`;
  const pages = { [start]: listPage({ years, archived: true }), [`${start}?timeFilter=archived`]: listPage({ years, archived: true }) };
  for (const year of years) {
    const details = `/your-orders/order-details?orderID=${id(year)}`;
    pages[`${start}?timeFilter=year-${year}`] = listPage({ years, archived: true, cards: [card({ id: id(year), placed: `${year}年6月1日`, total: '￥100', details })] });
    pages[JP + details] = detailsPage({ id: id(year), date: `${year}年6月1日`, shipments: [{ status: '', items: [{ asin: 'B0GGGGGGG1', title: 'A', price: '￥100' }] }], summary: [] });
  }
  const all = await run({ start, pages });
  assert.deepEqual(Object.keys(all.lists), ['year-2023', 'year-2022']);
  const again = await run({ start, pages, lists: all.lists });
  assert.deepEqual(again.emitted, all.emitted);
  assert.deepEqual(again.visited.filter((url) => /timeFilter/.test(url)), [`${start}?timeFilter=year-2024`, `${start}?timeFilter=archived`]);
  // The cutoff may have moved since the list was saved.
  const later = await run({ start, pages, lists: all.lists, since: '2022-07-01' });
  assert.deepEqual(later.emitted.map((line) => line.order_id), [id(2024), id(2023)]);
});

test('recognizes a signed-in order list', async () => {
  for (const [html, expected] of [
    [listPage({ years: [2024] }), true],
    [listPage({ years: [2024], name: 'orderFilter' }), true],
    ['<form name="signIn"><input type="email"></form>', false],
  ]) {
    await page.setContent(html);
    assert.equal(await page.evaluate(amazon.signedIn), expected);
  }
});

test('reads Amazon Fresh orders with row totals and refunded items', async () => {
  const start = `${JP}/your-orders/orders`;
  const id = '503-7777777-7777777';
  const href = `/uff/your-account/order-details?orderID=${id}`;
  const list = listPage({ years: [2024], cards: [card({ id, placed: '2024年6月1日', total: '￥1,700', details: href, asins: ['B0FFFFFFF1', 'B0FFFFFFF2', 'B0FFFFFFF3'] })] });
  const row = (asin, title, qty, total, refunded) => `<div id="${asin}-item-grid-row" class="a-row"><div class="a-row">
    <div class="a-column a-span6"><a class="a-link-normal a-text-normal" href="/dp/${asin}">${title}</a></div>
    <div class="a-column a-span1 a-text-center">${qty}</div><div class="a-column a-span2"><span id="${asin}-item-total-price">${total}</span></div></div>
    ${refunded ? `<div class="a-box ufpo-item-status"><span>${refunded}</span> <span>-¥300</span></div>` : ''}</div>`;
  const sum = (label, value) => `<div class="a-row"><div class="a-column"><dt>${label}</dt></div><div class="a-column"><dd><span>${value}</span></dd></div></div>`;
  const details = `<html><body><script>const other = '111-1111111-1111111';</script><div>Order# ${id}</div>
    <dl class="ufpo-order-summary-list">${sum('Item(s) Subtotal:', '¥1,700')}${sum('Delivery Fee:', '¥390')}</dl>
    <div hidden class="ufpo-item-list-table">${row('B0FFFFFFF1', 'Milk', 2, '¥500')}${row('B0FFFFFFF2', 'Ham', 1, '¥300', 'Refunded (1)')}${row('B0FFFFFFF3', 'Rice', 3, '¥900', 'Cancelled (1)')}</div></body></html>`;
  const read = async (html) => (await run({ start, pages: { [start]: list, [`${start}?timeFilter=year-2024`]: list, [`${JP}${href}`]: html } })).emitted
    .map(({ title, quantity, total, status }) => [title, quantity, total, status]);
  assert.deepEqual(await read(details), [['Milk', 2, '500', undefined], ['Ham', 1, '300', 'refunded'], ['Rice', 3, '900', undefined]]);
  // Row totals are net of the discount, so a gap of exactly that size is not a missing item.
  const discounted = details.replace('Refunded (1)', '')
    .replace('¥1,700', '¥2,300').replace('</dl>', `${sum('Deals &amp; Discounts', '-¥600')}</dl>`);
  assert.equal((await read(discounted)).length, 3);
  await assert.rejects(read(discounted.replace('-¥600', '-¥1')), /differ from subtotal/);
  // Other orders link to a page that holds the items.
  const items = `/uff/your-account/order-details/fopo?orderID=${id}&page=itemmod`;
  const preview = details.replace(/<div hidden.*<\/div>/s, `<a id="ufpo-view-item-details" href="${items}">View all</a>`);
  const { emitted } = await run({ start, pages: { [start]: list, [`${start}?timeFilter=year-2024`]: list, [`${JP}${href}`]: preview, [`${JP}${items}`]: details } });
  assert.equal(emitted.length, 3);
  // Items of another order, or of an unknown one, must not be recorded under this order.
  for (const [number, reason] of [['503-1111111-1111111', /shows order 503-1111111-1111111/], ['', /shows order none/]]) {
    const wrong = details.replace(`Order# ${id}`, number);
    await assert.rejects(run({ start, pages: { [start]: list, [`${start}?timeFilter=year-2024`]: list, [`${JP}${href}`]: preview, [`${JP}${items}`]: wrong } }), reason);
  }
});

test('reloads incomplete list and detail pages instead of losing orders', async () => {
  const start = `${JP}/your-orders/orders`;
  const url = `${start}?timeFilter=year-2024`;
  const id = '249-8888888-8888888';
  const detailsUrl = `${JP}/your-orders/order-details?orderID=${id}`;
  const list = listPage({ years: [2024], next: '', cards: [card({ id, placed: '2024年6月1日', total: '￥1,000', details: `/your-orders/order-details?orderID=${id}` })] });
  const pages = { [start]: list, [url]: list, [detailsUrl]: detailsPage({ id, date: '2024年6月1日', shipments: [{ status: '', items: [{ asin: 'B0GGGGGGG1', title: 'A', price: '￥1,000' }] }], summary: [] }) };
  const cut = `document.querySelector('.a-pagination').insertAdjacentHTML('beforeend', '<li>2</li>')`;
  const { emitted, visited } = await run({ start, pages, changes: {
    [url]: [cut, `document.querySelector('select').value = 'months-3'`],
    [detailsUrl]: [`document.querySelector('[data-component="orderId"]').textContent = '249-1111111-1111111'`],
  } });
  assert.equal(emitted.length, 1);
  assert.deepEqual(visited, [url, url, url, detailsUrl, detailsUrl]);
  await assert.rejects(run({ start, pages, changes: { [url]: [cut, cut, cut] } }), /year-2024 page 1 has no link to the next of 2 pages/);
});

test('fails closed on unknown layouts and partial order details', async () => {
  const start = `${JP}/your-orders/orders`;
  const order = card({ id: '249-8888888-8888888', placed: '2024年6月1日', total: '￥3,000', details: '/your-orders/order-details?orderID=249-8888888-8888888', asins: ['B0GGGGGGG1', 'B0GGGGGGG2'] });
  const list = listPage({ years: [2024], cards: [order] });
  const detailsUrl = `${JP}/your-orders/order-details?orderID=249-8888888-8888888`;
  const base = { [start]: list, [`${JP}/your-orders/orders?timeFilter=year-2024`]: list };
  const itemA = { asin: 'B0GGGGGGG1', title: 'A', price: '￥1,000' };
  const itemB = { asin: 'B0GGGGGGG2', title: 'B', price: '￥2,000' };
  const details = (items, summary = [['商品の小計:', '￥3,000']]) => detailsPage({ id: '249-8888888-8888888', date: '2024年6月1日', shipments: [{ status: '', items }], summary });

  await assert.rejects(run({ start, pages: { [start]: '<html><body><div class="order-card">?</div></body></html>' } }), /time filter not found/);
  await assert.rejects(run({ start, pages: { ...base, [detailsUrl]: details([itemA]) } }), /missing items B0GGGGGGG2/);
  await assert.rejects(run({ start, pages: { ...base, [detailsUrl]: details([itemA, { ...itemB, price: '' }]) } }), /has no price/);
  await assert.rejects(run({ start, pages: { ...base, [detailsUrl]: details([itemA, itemB], [['商品の小計:', '￥4,000']]) } }), /differ from subtotal/);
  for (const charged of ['￥2,900', '￥3,001']) {
    const { emitted } = await run({ start, pages: { ...base, [detailsUrl]: details([itemA, itemB], [['商品の小計:', charged]]) } });
    assert.deepEqual(emitted.map((line) => line.total), ['1000', '2000']);
  }
  await assert.rejects(run({ start, pages: { ...base, [detailsUrl]: '<html><body>maintenance</body></html>' } }), /shows order none/);
  const noDate = listPage({ years: [2024], cards: [card({ id: '249-8888888-8888888', placed: '不明', total: '￥3,000' })] });
  await assert.rejects(run({ start, pages: { [start]: noDate, [`${JP}/your-orders/orders?timeFilter=year-2024`]: noDate } }), /without parseable date/);
  await assert.rejects(run({ start: 'https://www.amazon.example/your-orders/orders', pages: { 'https://www.amazon.example/your-orders/orders': list } }), /unsupported Amazon host/);
});
