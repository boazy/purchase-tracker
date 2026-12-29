'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');

const load = (...files) => files.map(f => readFileSync(path.join(__dirname, '../src', f), 'utf8')).join('\n');
const { nativeSession, nativeProfiles } = new Function(load('links.js', 'native.js') + ';return {nativeSession, nativeProfiles}')();
const shopify = new Function(load('shopify.js') + ';return shopify')();
const aliexpress = new Function(load('aliexpress.js') + ';return aliexpress')();

const NONCE = '0123456789abcdef0123456789abcdef';

let browser;
test.before(async () => { browser = await chromium.launch({channel: 'chrome', headless: true}); });
test.after(async () => { await browser?.close(); });

// The ego lite runtime globals, backed by an offline Chromium page and its own CDP session.
function ego(routes, {profiles = [{id: 7, name: 'Work'}], cookies = []} = {}) {
  const fake = {
    out: [],
    tasks: [],
    write: line => fake.out.push(line),
    profiles: async () => profiles,
    async createTaskSpace(name, {profileId}) {
      const context = await browser.newContext();
      if (cookies.length) await context.addCookies(cookies);
      await context.route('**/*', async route => {
        const request = route.request();
        const fixture = routes[request.url()];
        if (!fixture) return route.fulfill({status: 404, contentType: 'text/plain', body: 'not found'});
        if (typeof fixture === 'string') return route.fulfill({status: 200, contentType: 'text/html; charset=utf-8', body: fixture});
        return route.fulfill({status: 200, contentType: 'application/json', body: JSON.stringify(fixture(request))});
      });
      const page = await context.newPage();
      const cdp = await context.newCDPSession(page);
      const events = [];
      for (const method of ['Network.requestWillBeSent', 'Network.responseReceived', 'Network.loadingFinished', 'Network.loadingFailed', 'Network.dataReceived']) {
        cdp.on(method, params => events.push({method, params, sessionId: 'S'}));
      }
      const json = value => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
      const egoPage = {
        goto: async (url, {waitUntil, timeout}) => { await page.goto(url, {waitUntil, timeout}); return {}; },
        url: async () => page.url(),
        evaluate: (fn, arg) => typeof fn === 'function' ? page.evaluate(fn, json(arg)) : page.evaluate(fn),
        waitForLoadState: (state, options) => page.waitForLoadState(state, options),
        click: async selector => {
          assert.match(selector, /^loc=css:\[data-purchases-target="[0-9a-f]+-\d+"\]$/);
          await page.click(selector.slice('loc=css:'.length));
        },
        cdp: async (method, params) => {
          // ego lite refuses cookie reads from its Node runtime.
          if (/cookie/i.test(method)) throw Error('Reading cookies is not allowed');
          return cdp.send(method, params);
        },
        events: async () => events.splice(0),
      };
      const task = {name, profileId, kept: null, page: label => { assert.equal(label, 'p1'); return egoPage; },
        finish: async ({keep}) => { task.kept = keep; await context.close(); }};
      fake.tasks.push(task);
      return task;
    },
  };
  fake.frames = () => fake.out.map(line => { assert.ok(line.startsWith(`${NONCE} `), line); return line.slice(NONCE.length + 1); });
  fake.lines = () => fake.frames().filter(f => f.startsWith('line ')).map(f => JSON.parse(f.slice(5)));
  return fake;
}

const config = (start, hosts, since = null) => ({nonce: NONCE, profileId: '7', start, hosts, since});

// New Shopify customer accounts render from Customer Account API responses read off the network.
const accounts = 'https://shopify.com';
const usd = amount => ({amount, currencyCode: 'USD'});
const item = (id, name, variant, quantity, total) => ({id: `gid://shopify/LineItem/${id}`, name, title: name, variantTitle: null,
  variantId: `gid://shopify/ProductVariant/${variant}`, quantity, price: usd(String(Number(total) / quantity)), totalPrice: usd(total)});
const app = `<!doctype html><html><body><div id="app">Loading…</div><script>
(async () => {
  let after = null;
  const app = document.getElementById('app');
  app.innerHTML = '<h1>Orders</h1><div id="orders"></div>';
  async function load() {
    const c = (await (await fetch('/12345/account/customer/api/unstable/graphql', {method: 'POST', headers: {'content-type': 'application/json'},
      body: JSON.stringify({variables: {after}})})).json()).data.customer.orders;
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
const shopifyRoutes = {
  [`${accounts}/12345/account/orders`]: app,
  [`${accounts}/12345/account/customer/api/unstable/graphql`]: request => {
    const page = (nodes, hasNextPage, endCursor) => ({data: {customer: {orders: {nodes, pageInfo: {hasNextPage, endCursor}}}}});
    if (!request.postDataJSON().variables.after) return page([{id: 'gid://shopify/Order/5001', name: '#3002', processedAt: '2026-12-18T22:10:00Z',
      financialStatus: 'PAID', fulfillmentStatus: 'FULFILLED', lineItems: {nodes: [item(9001, 'Trail Socks', 51, 2, '30.0')], pageInfo: {hasNextPage: false}}}], true, 'c1');
    return page([{id: 'gid://shopify/Order/4999', name: '#3000', processedAt: '2026-11-15T12:00:00Z', financialStatus: 'PAID',
      fulfillmentStatus: 'UNFULFILLED', lineItems: {nodes: [item(7001, 'Hat', 61, 1, '20.0')], pageInfo: {hasNextPage: false}}}], false, 'c2');
  },
};

test('Shopify reads Customer Account API responses and loads more orders through role locators', async () => {
  const fake = ego(shopifyRoutes);
  await nativeSession(fake, config(`${accounts}/12345/account/orders`, ['shopify.com']), shopify);
  assert.equal(fake.frames().at(-1), 'done');
  assert.deepEqual(fake.lines(), [
    {reference: '#3002:51', title: 'Trail Socks', purchased: '2026-12-18', currency: 'USD', total: '30.0', quantity: 2, order_id: '#3002', status: 'fulfilled',
      order_url: `${accounts}/12345/account/orders/5001`},
    {reference: '#3000:61', title: 'Hat', purchased: '2026-11-15', currency: 'USD', total: '20.0', quantity: 1, order_id: '#3000', status: 'unfulfilled',
      order_url: `${accounts}/12345/account/orders/4999`},
  ]);
  assert.equal(fake.tasks[0].profileId, 7, 'numeric profile ids are passed back unchanged');
  assert.deepEqual(fake.tasks[0].kept, []);
});

// AliExpress appends cards when "View orders" is pressed and prints "$" without a currency code.
const card = (id, date) => `<div class="order-item"><div class="order-item-header">
  <div class="order-item-header-status"><span class="order-item-header-status-text">Completed</span></div>
  <div class="order-item-header-right"><div class="order-item-header-right-info"><div>Order date: ${date}</div><div>Order ID: ${id}</div></div>
  <a href="//www.aliexpress.com/p/order/detail.html?orderId=${id}">Order details</a></div></div>
  <div class="order-item-store"><a class="order-item-store-name" href="//www.aliexpress.com/store/1"><span>Gadget Store</span></a></div></div>`;
const detail = (id, title, price) => `<!doctype html><html><body><div class="order-detail-main">
  <div class="order-block order-status"><div class="order-status-title">Completed</div></div>
  <div class="order-detail-item"><div class="order-detail-item-content">
    <a class="order-detail-item-content-img" href="//www.aliexpress.com/item/1005001.html"></a>
    <div class="order-detail-item-content-info"><div class="item-title"><a href="//www.aliexpress.com/item/1005001.html">${title}</a></div>
    <div class="item-price"><div>${price}</div><span class="item-price-quantity">x1</span></div></div></div></div>
  <div class="order-detail-info"><div class="order-detail-info-item">Order ID: ${id}</div></div></div></body></html>`;
const aliRoutes = {
  'https://www.aliexpress.com/p/order/index.html': `<!doctype html><html><body><div class="order-content">${card('8190000000000001', 'Dec 20, 2026')}</div>
    <div class="order-more"><button type="button" style="display:none">Hidden</button><button type="button"><span>View orders</span></button></div>
    <script>document.querySelectorAll('.order-more button')[1].addEventListener('click', () => setTimeout(() => {
      document.querySelector('.order-content').insertAdjacentHTML('beforeend', ${JSON.stringify(card('8190000000000002', 'Nov 3, 2026'))});
      document.querySelector('.order-more').remove();
    }, 50));</script></body></html>`,
  'https://www.aliexpress.com/p/order/detail.html?orderId=8190000000000001': detail('8190000000000001', 'USB-C cable', '$3.45'),
  'https://www.aliexpress.com/p/order/detail.html?orderId=8190000000000002': detail('8190000000000002', 'Desk lamp', '$12.00'),
};

test('AliExpress uses the visible load-more button, $$eval and only the currency preference cookie', async () => {
  const cookies = [
    {name: 'aep_usuc_f', value: 'site=usa&c_tp=USD&region=US', domain: '.aliexpress.com', path: '/'},
    {name: 'xman_t', value: 'session-secret', domain: '.aliexpress.com', path: '/'},
  ];
  const fake = ego(aliRoutes, {cookies});
  await nativeSession(fake, config('https://www.aliexpress.com/p/order/index.html', ['www.aliexpress.com']), aliexpress);
  assert.equal(fake.frames().at(-1), 'done');
  assert.deepEqual(fake.lines().map(l => [l.reference, l.currency, l.total]),
    [['8190000000000001:1005001', 'USD', '3.45'], ['8190000000000002:1005001', 'USD', '12.00']]);

  const seen = ego(aliRoutes, {cookies});
  await nativeSession(seen, config('https://www.aliexpress.com/p/order/index.html', ['www.aliexpress.com']),
    async ({page, emit}) => emit({reference: 'c', purchased: '2026-12-01', cookies: await page.context().cookies()}));
  assert.deepEqual(seen.lines()[0].cookies, [{name: 'aep_usuc_f', value: 'c_tp=USD', domain: 'www.aliexpress.com', path: '/'}]);
});

const shop = 'https://shop.example.com';
const plain = body => `<!doctype html><html><body>${body}</body></html>`;

test('order links are sanitized, adapter-set links dropped and older lines filtered', async () => {
  const fake = ego({[`${shop}/orders`]: plain('<p>Orders</p>')});
  await nativeSession(fake, config(`${shop}/orders`, ['shop.example.com'], '2026-12-01'), async ({page, emit}) => {
    await assert.rejects(page.waitForFunction(() => false, undefined, {timeout: 200}), {name: 'TimeoutError'});
    await emit({reference: 'a', purchased: '2026-12-02'}, `${shop}/orders/1?orderId=1&token=private#frag`);
    await emit({reference: 'b', purchased: '2026-12-03', order_url: 'https://evil.example/'});
    await emit({reference: 'old', purchased: '2026-11-30'});
  });
  assert.deepEqual(fake.lines(), [
    {reference: 'a', purchased: '2026-12-02', order_url: `${shop}/orders/1?orderId=1`},
    {reference: 'b', purchased: '2026-12-03'},
  ]);
});

test('failures report only a code and always finish the task space', async () => {
  const routes = {
    [`${shop}/orders`]: plain('<p>Orders</p>'),
    [`${shop}/account`]: plain('<input type="password">'),
    [`${shop}/account/login`]: plain('<p>Welcome</p>'),
  };
  const cases = [
    [async ({visit}) => visit(`${shop}/account`), 'fail 10'],
    [async ({visit}) => visit(`${shop}/account/login`), 'fail 10'],
    [async ({visit}) => visit(`${shop}/missing`), 'fail 10'],
    [async ({visit}) => visit('https://evil.example/orders'), 'fail 13'],
    [async ({emit}) => emit({reference: 'x', purchased: '2026-12-02'}, 'https://evil.example/orders/1'), 'fail 13'],
    [async () => { throw Error('receipt for Jane Doe, card 4242'); }, 'fail 12'],
    [async ({emit}) => { await emit({reference: 'x'}); await emit({reference: 'x'}); }, 'fail 12'],
  ];
  for (const [adapter, expected] of cases) {
    const fake = ego(routes);
    await nativeSession(fake, config(`${shop}/orders`, ['shop.example.com']), adapter);
    assert.equal(fake.frames().at(-1), expected);
    assert.ok(!fake.out.join('\n').includes('Jane'));
    assert.deepEqual(fake.tasks[0].kept, []);
  }
  const missing = ego(routes);
  await nativeSession(missing, {...config(`${shop}/orders`, ['shop.example.com']), profileId: 'other'}, async () => {});
  assert.deepEqual(missing.frames(), ['fail 14']);
  assert.equal(missing.tasks.length, 0);
});

test('profile choices print string ids and names only', async () => {
  const fake = ego({}, {profiles: [{id: 7, name: 'Work', email: 'jane@example.com'}, {profileId: 'Default'}, {name: 'no id'}]});
  await nativeProfiles(fake, NONCE);
  assert.deepEqual(fake.frames(), [`profiles ${JSON.stringify([{id: '7', name: 'Work'}, {id: 'Default', name: null}])}`]);
});
