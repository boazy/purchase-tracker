'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const shopify = new Function(readFileSync(path.join(__dirname, '../src/shopify.js'), 'utf8') + ';return shopify')();

let browser;
test.before(async () => { browser = await chromium.launch({channel: 'chrome', headless: true}); });
test.after(async () => { await browser?.close(); });

// Serves fixtures offline; strings are HTML, functions build JSON from the request.
async function run(routes, start, since = null, saved) {
  const record = recorder(saved);
  const context = await browser.newContext();
  await context.route('**/*', async route => {
    const request = route.request();
    const fixture = routes[request.url()];
    if (!fixture) return route.fulfill({status: 404, contentType: 'text/plain', body: 'not found'});
    if (typeof fixture === 'string') return route.fulfill({status: 200, contentType: 'text/html; charset=utf-8', body: fixture});
    return route.fulfill({status: 200, contentType: 'application/json', body: JSON.stringify(fixture(request))});
  });
  const page = await context.newPage();
  const visited = [];
  const visit = async url => {
    const next = new URL(url, start);
    assert.equal(next.hostname, new URL(start).hostname);
    visited.push(next.href);
    const response = await page.goto(next.href, {waitUntil: 'domcontentloaded'});
    if (!response.ok()) throw Error(`HTTP ${response.status()} for ${next.href}`);
  };
  const lines = [];
  const emit = async line => {
    assert.ok(!lines.some(l => l.reference === line.reference), `repeated ${line.reference}`);
    lines.push(line);
  };
  try {
    await visit(start);
    await shopify({page, start, visit, emit, since, progress: record.progress});
  } finally { await context.close(); }
  return {lines, visited, orders: record.orders(), status: record.finished()};
}

const layout = body => `<!doctype html><html><head><title>Account</title></head><body>
<header><a href="/">Example Goods</a> <a href="/account/logout">Log out</a></header><main>${body}</main>
<footer><a href="/policies/refund-policy">Refund policy</a></footer></body></html>`;

// Dawn customers/account.liquid order history.
const dawnList = (orders, next) => layout(`<h1>Account</h1><h2>Order history</h2>
<table role="table" class="order-history"><thead role="rowgroup"><tr role="row">
<th id="ColumnOrder" scope="col" role="columnheader">Order</th><th id="ColumnDate" scope="col" role="columnheader">Date</th>
<th id="ColumnPayment" scope="col" role="columnheader">Payment status</th><th id="ColumnFulfillment" scope="col" role="columnheader">Fulfillment status</th>
<th id="ColumnTotal" scope="col" role="columnheader">Total</th></tr></thead><tbody role="rowgroup">
${orders.map(o => `<tr role="row"><td id="RowOrder" role="cell" headers="ColumnOrder" data-label="Order"><a href="/account/orders/${o.token}" role="link" aria-label="Order ${o.name}">${o.name}</a></td>
<td headers="RowOrder ColumnDate" role="cell" data-label="Date"><time datetime="${o.at}">${o.date}</time></td>
<td headers="RowOrder ColumnPayment" role="cell" data-label="Payment status">${o.payment}</td>
<td headers="RowOrder ColumnFulfillment" role="cell" data-label="Fulfillment status">${o.fulfillment}</td>
<td headers="RowOrder ColumnTotal" role="cell" data-label="Total">${o.total}</td></tr>`).join('\n')}
</tbody></table>
<div class="pagination-wrapper"><nav class="pagination" role="navigation"><ul class="pagination__list list-unstyled" role="list">
${next ? `<li><a href="/account?page=${next}" class="pagination__item link" aria-label="Page ${next}">${next}</a></li>
<li><a href="/account?page=${next}" class="pagination__item pagination__item--prev pagination__item-arrow link motion-reduce" aria-label="Next page"><span>›</span></a></li>` : ''}
</ul></nav></div>
<h2>Account details</h2><a href="/account/addresses">View addresses (1)</a>`);

const dawnRow = l => {
  const key = l.key;
  const money = (regular, final) => regular
    ? `<dl><dt class="visually-hidden">Regular price</dt><dd class="regular-price"><s>${regular}</s></dd><dt class="visually-hidden">Sale price</dt><dd class="price">${final}</dd></dl>`
    : final;
  return `<tr role="row"><td id="Row${key}" headers="ColumnProduct" role="rowheader" scope="row" data-label="Product">
<div>${l.photo ? `<img src="${l.photo}" alt="" width="50">` : ''}<a href="${l.href}">${l.title}</a>${l.discountNote ? `<ul class="order-discount-list"><li>${l.discountNote}</li></ul>` : ''}</div></td>
<td headers="Row${key} ColumnSku" role="cell" data-label="SKU">${l.sku}</td>
<td headers="Row${key} ColumnPrice" role="cell" data-label="Price">${money(l.regularPrice, l.price)}</td>
<td headers="Row${key} ColumnQuantity" role="cell" data-label="Quantity">${l.quantity}</td>
<td headers="Row${key} ColumnTotal" role="cell" data-label="Total">${money(l.regularTotal, l.total)}</td></tr>`;
};

// Dawn customers/order.liquid.
const dawnOrder = o => layout(`<div class="customer order"><div><h1>Account</h1><a href="/account">Return to Account details</a></div>
<div><div><h2>Order ${o.name}</h2><p>Placed on <time datetime="${o.at}">${o.placed}</time></p>
${o.cancelled ? `<p>Order Cancelled on <time datetime="${o.cancelled}">later</time></p><p>Reason: Customer changed or cancelled order</p>` : ''}
<table role="table" class="order-details"><caption class="visually-hidden">Order ${o.name}</caption>
<thead role="rowgroup"><tr role="row"><th id="ColumnProduct" scope="col" role="columnheader">Product</th><th id="ColumnSku" scope="col" role="columnheader">SKU</th>
<th id="ColumnPrice" scope="col" role="columnheader">Price</th><th id="ColumnQuantity" scope="col" role="columnheader">Quantity</th><th id="ColumnTotal" scope="col" role="columnheader">Total</th></tr></thead>
<tbody role="rowgroup">${o.lines.map(dawnRow).join('\n')}</tbody>
<tfoot role="rowgroup">${o.foot.map(([id, label, value]) => `<tr role="row"><td id="${id}" role="rowheader" scope="row" colspan="4">${label}</td><td headers="${id}" role="cell" data-label="${label}">${value}</td></tr>`).join('\n')}</tfoot>
</table></div>
<div><h2>Billing address</h2><p><strong>Payment Status:</strong> ${o.payment}</p><address>Jane Doe</address>
<h2>Shipping address</h2><p><strong>Fulfillment Status:</strong> ${o.fulfillment}</p><address>Jane Doe</address></div></div></div>`);

const shop = 'https://goods.example';
const classicRoutes = {
  [`${shop}/account`]: dawnList([
    {token: 'a1b2c3', name: '#1003', at: '2026-12-20T09:15:00Z', date: 'December 20, 2026', payment: 'Paid', fulfillment: 'Fulfilled', total: '$107.60'},
    {token: 'd4e5f6', name: '#1002', at: '2026-12-10T18:02:00Z', date: 'December 10, 2026', payment: 'Paid', fulfillment: 'Unfulfilled', total: '$23.44'},
  ], 2),
  [`${shop}/account?page=2`]: dawnList([
    {token: '0a9b8c', name: '#1001', at: '2026-11-02T07:00:00Z', date: 'November 2, 2026', payment: 'Refunded', fulfillment: 'Unfulfilled', total: '$0.00'},
  ]),
  [`${shop}/account/orders/a1b2c3`]: dawnOrder({
    name: '#1003', at: '2026-12-20T09:15:00Z', placed: 'December 20, 2026 at 9:15 am', payment: 'Paid', fulfillment: 'Fulfilled',
    lines: [
      {key: '40000000001:9f8e7d6c5b4a39281706f5e4d3c2b1a0', href: '/products/linen-shirt?variant=40000000001', title: 'Linen Shirt - Large', sku: 'LS-L',
        photo: '//cdn.shopify.com/s/files/1/0001/0002/files/linen.jpg?v=1&width=100',
        regularPrice: '$40.00', price: '$35.00', quantity: 2, regularTotal: '$80.00', total: '$70.00', discountNote: 'SAVE10 (-$10.00)'},
      {key: 'f00dfeedbeefcafe0123456789abcdef', href: '', title: 'Gift wrapping', sku: '', price: '$25.00', quantity: 1, total: '$25.00'},
    ],
    foot: [['RowSubtotal', 'Subtotal', '$95.00'], ['RowShippingMethod', 'Shipping (Standard)', '$5.00'],
      ['RowTax', 'Tax (CA State Tax 8.0%)', '$7.60'], ['RowTotal', 'Total', '$107.60 USD']],
  }),
  [`${shop}/account/orders/d4e5f6`]: dawnOrder({
    name: '#1002', at: '2026-12-10T18:02:00Z', placed: 'December 10, 2026 at 6:02 pm', payment: 'Paid', fulfillment: 'Unfulfilled',
    lines: [{key: '40000000777:00112233445566778899aabbccddeeff', href: '/products/mug?variant=40000000777', title: 'Coffee Mug', sku: 'MUG', price: '$18.00', quantity: 1, total: '$18.00'}],
    foot: [['RowSubtotal', 'Subtotal', '$18.00'], ['RowDiscount', 'Discount (WELCOME)', '-$1.00'], ['RowShippingMethod', 'Shipping (Standard)', '$5.00'],
      ['RowTax', 'Tax (CA State Tax 8.0%)', '$1.44'], ['RowTotal', 'Total', '$23.44 USD']],
  }),
  [`${shop}/account/orders/0a9b8c`]: dawnOrder({
    name: '#1001', at: '2026-11-02T07:00:00Z', placed: 'November 2, 2026 at 7:00 am', cancelled: '2026-11-03T08:00:00Z', payment: 'Refunded', fulfillment: 'Unfulfilled',
    lines: [{key: '40000000555:aaaabbbbccccddddeeeeffff00001111', href: '/products/cap?variant=40000000555', title: 'Wool Cap', sku: 'CAP', price: '$22.00', quantity: 1, total: '$22.00'}],
    foot: [['RowSubtotal', 'Subtotal', '$22.00'], ['RowTotal', 'Total', '$22.00 USD']],
  }),
};

test('classic Dawn account: paginates, reads order details and line totals', async () => {
  const {lines, visited} = await run(classicRoutes, `${shop}/account`);
  assert.deepEqual(lines, [
    {reference: '#1003:40000000001', title: 'Linen Shirt - Large', purchased: '2026-12-20', currency: 'USD', total: '70.00', quantity: 2,
      order_id: '#1003', discount: '10.00', status: 'fulfilled', photo_url: 'https://cdn.shopify.com/s/files/1/0001/0002/files/linen.jpg?v=1&width=100'},
    {reference: '#1003:custom', title: 'Gift wrapping', purchased: '2026-12-20', currency: 'USD', total: '25.00', quantity: 1, order_id: '#1003', status: 'fulfilled'},
    {reference: '#1002:40000000777', title: 'Coffee Mug', purchased: '2026-12-10', currency: 'USD', total: '18.00', quantity: 1, order_id: '#1002',
      tax: '1.44', shipping: '5.00', discount: '1.00', status: 'unfulfilled'},
    {reference: '#1001:40000000555', title: 'Wool Cap', purchased: '2026-11-02', currency: 'USD', total: '22.00', quantity: 1, order_id: '#1001', status: 'cancelled'},
  ]);
  assert.ok(visited.includes(`${shop}/account?page=2`));
});

test('classic account: since stops before older orders and pages', async () => {
  const {lines, visited} = await run(classicRoutes, `${shop}/account`, '2026-12-15');
  assert.deepEqual(lines.map(l => l.reference), ['#1003:40000000001', '#1003:custom']);
  assert.ok(!visited.some(u => u.endsWith('/d4e5f6') || u.includes('page=2')));
});

// Debut-style responsive tables with localized money, text dates and the theme currency global.
test('classic Debut account: European money format and Shopify.currency', async () => {
  const eu = 'https://boutique.example';
  const debut = body => `<!doctype html><html><head><script>window.Shopify = {shop: "boutique.myshopify.com", currency: {active: "EUR", rate: "1.0"}};</script></head>
<body><a href="/account/logout">Abmelden</a><main>${body}</main></body></html>`;
  const routes = {
    [`${eu}/account`]: debut(`<table class="responsive-table"><thead><tr><th scope="col">Order</th><th scope="col">Date</th><th scope="col">Total</th></tr></thead>
<tbody><tr class="responsive-table-row"><td data-label="Order"><a href="/account/orders/77aa" class="btn btn--secondary btn--small">#2040</a></td>
<td data-label="Date">2 November 2026</td><td data-label="Total">1.244,56 €</td></tr></tbody></table>`),
    [`${eu}/account/orders/77aa`]: debut(`<h2>Order #2040</h2><p>Placed on 2 November 2026</p>
<table class="responsive-table order-table"><thead><tr><th scope="col">Product</th><th scope="col">SKU</th><th scope="col">Price</th><th scope="col">Quantity</th><th scope="col">Total</th></tr></thead>
<tbody><tr class="responsive-table-row" id="41111111111:0123456789abcdef0123456789abcdef"><td data-label="Product"><a href="/products/sofa?variant=41111111111">Sofa</a></td>
<td data-label="SKU">SOFA-1</td><td data-label="Price">1.234,56 €</td><td data-label="Quantity">1</td><td data-label="Total">1.234,56 €</td></tr></tbody>
<tfoot><tr class="responsive-table-row"><td colspan="4">Subtotal</td><td data-label="Subtotal">1.234,56 €</td></tr>
<tr class="responsive-table-row"><td colspan="4">Shipping (DHL)</td><td data-label="Shipping">10,00 €</td></tr>
<tr class="responsive-table-row"><td colspan="4">Total</td><td data-label="Total">1.244,56 €</td></tr></tfoot></table>`),
  };
  const {lines} = await run(routes, `${eu}/account`);
  assert.deepEqual(lines, [{reference: '#2040:41111111111', title: 'Sofa', purchased: '2026-11-02', currency: 'EUR', total: '1234.56', quantity: 1,
    order_id: '#2040', shipping: '10.00'}]);
});

test('classic account: partial line rows are errors, not skipped', async () => {
  const routes = {...classicRoutes};
  routes[`${shop}/account/orders/a1b2c3`] = routes[`${shop}/account/orders/a1b2c3`].replace('data-label="Quantity">2<', 'data-label="Quantity"><');
  await assert.rejects(run(routes, `${shop}/account`), /Incomplete Shopify line/);
});

test('unknown account layout is an error', async () => {
  const routes = {[`${shop}/account`]: '<!doctype html><html><body><h1>Welcome</h1><p>Something else</p></body></html>'};
  await assert.rejects(run(routes, `${shop}/account`), /Unknown Shopify account layout/);
});

test('recognizes a signed-in account', async () => {
  const page = await browser.newPage();
  try {
    let body;
    await page.route('**/*', route => route.fulfill({contentType: 'text/html', body}));
    const signedIn = layout('<h2>Order history</h2>');
    for (const [html, url, expected] of [
      [signedIn, `${shop}/account`, true],
      ['<a href="/12345/account/orders/5001">Order</a>', 'https://shopify.com/12345/account/orders', true],
      [signedIn, `${shop}/`, false],
      ['<a href="/account/login">Log in</a>', `${shop}/account`, false],
      ['<a href="/account/profile">Profile</a>', `${shop}/account/login`, false],
    ]) {
      body = html;
      await page.goto(url);
      assert.equal(await page.evaluate(shopify.signedIn), expected);
    }
  } finally { await page.close(); }
});

test('classic account without orders yields nothing', async () => {
  const routes = {[`${shop}/account`]: layout(`<h2>Order history</h2><p>You haven't placed any orders yet.</p><a href="/account/addresses">View addresses (0)</a>`)};
  assert.deepEqual((await run(routes, `${shop}/account`)).lines, []);
});

// New customer accounts: a client-rendered app that loads Customer Account API data.
const accounts = 'https://shopify.com';
const api = `${accounts}/12345/account/customer/api/unstable/graphql`;
const usd = amount => ({amount, currencyCode: 'USD'});
const item = (id, name, variantTitle, variant, quantity, total, discount = '0.0') => ({
  id: `gid://shopify/LineItem/${id}`, name, title: name, variantTitle, variantId: variant && `gid://shopify/ProductVariant/${variant}`,
  quantity, price: usd(String(Number(total) / quantity)), totalPrice: usd(total), totalDiscount: usd(discount)});
const full5001 = {
  id: 'gid://shopify/Order/5001', name: '#3002', processedAt: '2026-12-18T22:10:00Z', financialStatus: 'PAID', fulfillmentStatus: 'FULFILLED', cancelledAt: null,
  totalPrice: usd('74.0'), totalTax: usd('4.0'), totalShipping: usd('0.0'),
  lineItems: {nodes: [item(9001, 'Trail Socks', 'M', 51, 2, '30.0', '6.0'),
    {...item(9002, 'Water Bottle', 'Default Title', 52, 1, '46.0'), image: {url: 'https://cdn.shopify.com/s/files/1/0001/0002/files/bottle.png?v=7'}}], pageInfo: {hasNextPage: false, endCursor: 'x'}},
  fulfillments: {nodes: [{id: 'gid://shopify/Fulfillment/1', latestShipmentStatus: 'DELIVERED', updatedAt: '2026-12-22T15:00:00Z',
    events: {nodes: [{status: 'IN_TRANSIT', happenedAt: '2026-12-20T10:00:00Z'}, {status: 'DELIVERED', happenedAt: '2026-12-21T16:30:00Z'}]},
    fulfillmentLineItems: {nodes: [{lineItem: {id: 'gid://shopify/LineItem/9001'}}]}}]},
};
const list = (nodes, hasNextPage, endCursor) => ({data: {customer: {orders: {nodes, pageInfo: {hasNextPage, endCursor}}}}});
const app = mode => `<!doctype html><html><head><title>Orders</title></head><body><div id="app">Loading…</div><script>
(async () => {
  const app = document.getElementById('app');
  const call = async variables => (await fetch('/12345/account/customer/api/unstable/graphql', {method: 'POST', headers: {'content-type': 'application/json'},
    body: JSON.stringify({operationName: '${mode}', variables})})).json();
  if ('${mode}' === 'Order') {
    const o = (await call({id: location.pathname.split('/').pop()})).data.order;
    app.innerHTML = '<h1>Order ' + o.name + '</h1><p>' + o.lineItems.nodes.length + ' items</p>';
    return;
  }
  app.innerHTML = '<h1>Orders</h1><div id="orders"></div>';
  let after = null;
  async function load() {
    const c = (await call({after})).data.customer.orders;
    for (const o of c.nodes) {
      const a = document.createElement('a');
      a.href = '/12345/account/orders/' + o.id.split('/').pop();
      a.textContent = 'Order ' + o.name;
      document.getElementById('orders').appendChild(a);
    }
    after = c.pageInfo.endCursor;
    document.getElementById('more')?.remove();
    if (c.pageInfo.hasNextPage) {
      const b = document.createElement('button');
      b.id = 'more'; b.textContent = 'Load more orders'; b.onclick = load;
      app.appendChild(b);
    }
  }
  await load();
})();
</script></body></html>`;
const modernRoutes = {
  [`${accounts}/12345/account/orders`]: app('Orders'),
  [`${accounts}/12345/account/orders/5001`]: app('Order'),
  [api]: request => {
    const {operationName, variables} = request.postDataJSON();
    if (operationName === 'Order') {
      assert.equal(variables.id, '5001');
      return {data: {order: full5001}};
    }
    if (!variables.after) return list([
      {...full5001, lineItems: {nodes: full5001.lineItems.nodes.slice(0, 1), pageInfo: {hasNextPage: true, endCursor: 'l1'}}, fulfillments: undefined},
      {id: 'gid://shopify/Order/5000', name: '#3001', processedAt: '2026-12-05T08:00:00Z', financialStatus: 'PAID', fulfillmentStatus: 'UNFULFILLED',
        cancelledAt: null, totalTax: usd('0.8'), totalShipping: usd('3.5'),
        lineItems: {nodes: [item(8001, 'Gift Card', null, null, 1, '10.0')], pageInfo: {hasNextPage: false}}},
    ], true, 'c1');
    assert.equal(variables.after, 'c1');
    return list([{id: 'gid://shopify/Order/4999', name: '#3000', processedAt: '2026-11-15T12:00:00Z', financialStatus: 'REFUNDED', cancelledAt: '2026-11-16T09:00:00Z',
      lineItems: {nodes: [item(7001, 'Hat', 'Blue', 61, 1, '20.0')], pageInfo: {hasNextPage: false}}}], false, 'c2');
  },
};

test('new customer accounts: loads more orders and fetches truncated order details', async () => {
  const {lines, visited} = await run(modernRoutes, `${accounts}/12345/account/orders`);
  const byRef = Object.fromEntries(lines.map(l => [l.reference, l]));
  assert.equal(lines.length, 4);
  assert.deepEqual(byRef['#3002:51'], {reference: '#3002:51', title: 'Trail Socks - M', purchased: '2026-12-18', currency: 'USD', total: '24.0', quantity: 2,
    order_id: '#3002', discount: '6.0', status: 'delivered', delivered: '2026-12-21'});
  assert.deepEqual(byRef['#3002:52'], {reference: '#3002:52', title: 'Water Bottle', purchased: '2026-12-18', currency: 'USD', total: '46.0', quantity: 1,
    order_id: '#3002', status: 'fulfilled', photo_url: 'https://cdn.shopify.com/s/files/1/0001/0002/files/bottle.png?v=7'});
  assert.deepEqual(byRef['#3001:custom'], {reference: '#3001:custom', title: 'Gift Card', purchased: '2026-12-05', currency: 'USD', total: '10.0', quantity: 1,
    order_id: '#3001', tax: '0.8', shipping: '3.5', status: 'unfulfilled'});
  assert.equal(byRef['#3000:61'].status, 'cancelled');
  assert.deepEqual(visited.filter(u => /\/orders\/\d+$/.test(u)), [`${accounts}/12345/account/orders/5001`]);
});

test('new customer accounts: continues without reading saved orders again', async () => {
  const start = `${accounts}/12345/account/orders`;
  const all = await run(modernRoutes, start);
  const resumed = await run(modernRoutes, start, null, [[all.orders[0].key, []]]);
  assert.equal(resumed.orders.length, all.orders.length - 1);
  assert.equal(resumed.status.done, all.status.done);
  assert.ok(!resumed.visited.some(u => /\/orders\/5001$/.test(u)));
});

test('new customer accounts: since stops loading older pages', async () => {
  const routes = {...modernRoutes, [api]: request => {
    assert.ok(!request.postDataJSON().variables.after, 'loaded an older page');
    return modernRoutes[api](request);
  }};
  const {lines} = await run(routes, `${accounts}/12345/account/orders`, '2026-12-10');
  assert.deepEqual(lines.map(l => l.reference).sort(), ['#3002:51', '#3002:52']);
});
