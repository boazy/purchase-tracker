const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const yahoo = new Function(readFileSync(path.join(__dirname, '..', 'src', 'yahoo.js'), 'utf8') + ';return yahoo')();

const ORIGIN = 'https://odhistory.shopping.yahoo.co.jp';
const START = `${ORIGIN}/order-history/list`;

const page = (body) => `<!DOCTYPE html><html lang="ja"><head><meta charset="utf-8"><title>注文履歴 - Yahoo!ショッピング</title></head>
<body><div id="shpHeader"></div><div id="shpMain">${body}</div></body></html>`;

const filter = (count) => `
<div id="ordsea" class="mdOrderFilter">
  <p>注文件数 <span class="elCount">${count}</span>件</p>
  <form action="/order-history/list" method="get">
    <select name="year">
      <option value="" selected>過去1年</option>
      <option value="2026">2026年</option>
      <option value="2025">2025年</option>
      <option value="2024">2024年</option>
    </select>
    <input type="text" name="keyword" value="">
    <button type="submit">絞り込む</button>
  </form>
</div>`;

const order = ({ oid, status, store, form = true }) => `
<div class="elItemList">
  <div class="elSummary"><p class="elCurrentStatusText">${status}</p></div>
  <ul class="elProduct"><li class="elProductItem"><p class="elTitle"><a href="https://store.shopping.yahoo.co.jp/x/y.html"><span>商品</span></a></p></li></ul>
  <div class="elInfo">
    <div class="elStore"><div class="elStoreInfo"><p class="elName"><a href="https://store.shopping.yahoo.co.jp/${store.id}/"><span>${store.name}</span></a></p></div></div>
    <dl><dt>注文番号</dt><dd class="elOrderData">${oid || ''}</dd></dl>
  </div>
  <div class="elControl">${form ? `
    <form action="https://odhistory.shopping.yahoo.co.jp/order-history/details" method="post">
      <input type="hidden" name="list-catalog" value="${store.id}">
      <input type="hidden" name="catalog" value="${store.id}">
      <input type="hidden" name="oid" value="${oid}">
      <button type="submit">注文詳細・各種手続き</button>
    </form>` : '<p>注文をキャンセルする（残り25分）</p>'}
  </div>
</div>`;

const group = (date, orders) => `<div class="elOrderItem"><p class="elDate">${date}</p><div class="elItem">${orders.join('')}</div></div>`;

const list = (groups, { next = null, count = 0 } = {}) =>
  page(`<h1 class="mdPageTitle">注文履歴</h1>${filter(count)}<div id="ordhist">${groups.join('')}</div>
  ${next ? `<ul class="mdPager"><li><a class="elNext" href="${next}">次へ</a></li></ul>` : ''}`);

const stores = {
  teststore: { id: 'teststore', name: 'テストストア' },
  shopb: { id: 'shopb', name: '珈琲問屋B' },
  shopc: { id: 'shopc', name: 'かさ専門店' },
};

const orderA = order({ oid: 'teststore-10000101', status: '発送済み', store: stores.teststore });
const orderB = order({ oid: '', status: '注文受付中', store: stores.shopb, form: false });
const orderC = order({ oid: 'shopb-20000202', status: '注文確認中', store: stores.shopb });
const orderD = order({ oid: 'teststore-10000088', status: '発送済み', store: stores.teststore });
const orderE = order({ oid: 'shopc-30000003', status: 'キャンセル済み', store: stores.shopc });

const lists = {
  '/order-history/list': list(
    [group('2026年12月20日', [orderA]), group('2026年12月18日', [orderB, orderC])],
    { next: '/order-history/list?firstorder=4', count: 4 },
  ),
  '/order-history/list?firstorder=4': list([group('2026年11月02日', [orderD])], { count: 4 }),
  '/order-history/list?year=2026&keyword=': list([group('2026年12月20日', [orderA]), group('2026年11月02日', [orderD])], { count: 2 }),
  '/order-history/list?year=2025&keyword=': list([group('2025年07月07日', [orderE])], { count: 1 }),
  '/order-history/list?year=2024&keyword=': list([], { count: 0 }),
};

const details = ({ oid, date, lines, amounts }) =>
  page(`
<h1 class="mdPageTitle">注文履歴詳細</h1>
<div id="ordov" class="mdOrderNumber"><div class="elOrder">
  <dl class="elOrderDate"><dt class="elTitle">注文日時</dt><dd class="elDetail"><span>${date}</span></dd></dl>
  <dl class="elOrderNumber"><dt class="elTitle">注文番号</dt><dd class="elDetail"><span class="elOrderList">${oid}</span></dd></dl>
</div></div>
<div id="orddtl" class="mdOrderItem"><div class="elItem"><ul class="elList">
${lines
  .map(
    (l) => `<li class="elDetail">
    <p class="elImage"><a href="https://store.shopping.yahoo.co.jp/x/y.html"><img src="${l.photo ?? 'data:,'}" alt=""></a></p>
    <p class="elName"><a href="https://store.shopping.yahoo.co.jp/x/y.html"><span>${l.name}</span></a></p>
    <div class="elInfo">${l.price === undefined ? '' : `<p class="elPrice">${l.price}</p>`}<p class="elNum">数量：${l.num}</p><p class="elShipData">発送日：2026/12/21</p></div>
  </li>`,
  )
  .join('')}
</ul></div></div>
<div class="mdOrderDetail"><div class="elBill"><p class="elName"><span>山田 太郎</span></p></div>
  <div class="elPayMethod"><div class="elInfo"><p>PayPay残高等</p></div></div></div>
<div class="mdOrderReceipt"><div class="elTotalAmount"><ul class="elList">
${amounts.map(([label, value]) => `<li><dl><dt>${label}</dt><dd>${value}</dd></dl></li>`).join('')}
</ul></div></div>`);

const detailFixtures = {
  'teststore-10000101': {
    oid: 'teststore-10000101',
    date: '2026/12/20 21:04',
    lines: [
      { name: 'USB-C ケーブル 1m', price: '990円', num: 2 },
      { name: '充電器 65W', price: '4,380円', num: 1, photo: 'https://item-shopping.c.yimg.jp/i/j/teststore_charger65' },
    ],
    amounts: [['商品合計', '6,360円'], ['送料', '0円'], ['合計金額(税込)', '6,360円']],
  },
  'shopb-20000202': {
    oid: 'shopb-20000202',
    date: '2026/12/18 08:30',
    lines: [{ name: 'コーヒー豆 500g', price: '1,500円', num: 2, photo: '//item-shopping.c.yimg.jp/i/j/shopb_coffee500' }],
    amounts: [['商品合計', '3,000円'], ['送料', '600円'], ['ストアクーポン', '-300円'], ['ポイント利用', '-100円'], ['合計金額(税込)', '3,200円']],
  },
  'teststore-10000088': {
    oid: 'teststore-10000088',
    date: '2026/11/02 12:00',
    lines: [{ name: 'ノート A5', price: '330円', num: 3 }],
    amounts: [['商品合計', '990円'], ['送料', '無料'], ['合計金額(税込)', '990円']],
  },
  'shopc-30000003': {
    oid: 'shopc-30000003',
    date: '2025/07/07 19:45',
    lines: [{ name: '折りたたみ傘', price: '2,200円', num: 1 }],
    amounts: [['商品合計', '2,200円'], ['送料', '550円'], ['手数料', '330円'], ['合計金額(税込)', '3,080円']],
  },
};

const html = (body) => ({ status: 200, contentType: 'text/html; charset=utf-8', body });

let browser;
before(async () => {
  browser = await chromium.launch({ channel: 'chrome', headless: true });
});
after(async () => {
  await browser?.close();
});

async function run({ since = null, listPages = lists, detailPages = detailFixtures, saved, expired = false } = {}) {
  const record = recorder(saved);
  const context = await browser.newContext();
  const tab = await context.newPage();
  const visited = [];
  const fetched = [];
  await context.route(`${ORIGIN}/**`, async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.pathname === '/order-history/details' && request.method() === 'POST') {
      const oid = new URLSearchParams(request.postData() || '').get('oid');
      if (request.isNavigationRequest()) expired = false;
      else if (expired) return route.abort();
      else fetched.push(oid);
      const fixture = detailPages[oid];
      return route.fulfill(fixture ? html(details(fixture)) : { status: 404, body: 'not found' });
    }
    const body = listPages[url.pathname + url.search];
    return route.fulfill(body ? html(body) : { status: 404, body: 'not found' });
  });
  await context.route(/^(?!https:\/\/odhistory\.shopping\.yahoo\.co\.jp\/)/, (route) => route.abort());

  // Mirrors src/browser.cjs: allowlisted navigation plus duplicate and cutoff handling.
  const visit = async (target) => {
    const next = new URL(target, START);
    assert.equal(next.origin, ORIGIN);
    visited.push(next.pathname + next.search);
    const response = await tab.goto(next.href, { waitUntil: 'domcontentloaded' });
    if (!response?.ok()) throw Error('Store authentication required');
  };
  const lines = [];
  const seen = new Set();
  const emit = async (line) => {
    if (!line.reference || seen.has(line.reference)) throw Error('Missing or repeated order line');
    seen.add(line.reference);
    if (!since || line.purchased >= since) lines.push(line);
  };
  try {
    await visit(START);
    await yahoo({ page: tab, start: START, visit, emit, since, progress: record.progress });
    return { lines, visited, fetched, orders: record.orders(), status: record.finished() };
  } finally {
    await context.close();
  }
}

test('reads full history across pages and year filters, one record per line', async () => {
  const { lines, visited, fetched } = await run();
  assert.deepEqual(lines, [
    { reference: 'teststore-10000101#1', title: 'USB-C ケーブル 1m', purchased: '2026-12-20', currency: 'JPY', total: '1980', quantity: 2, order_id: 'teststore-10000101', seller: 'テストストア', status: '発送済み' },
    { reference: 'teststore-10000101#2', title: '充電器 65W', purchased: '2026-12-20', currency: 'JPY', total: '4380', quantity: 1, order_id: 'teststore-10000101', seller: 'テストストア', status: '発送済み', photo_url: 'https://item-shopping.c.yimg.jp/i/j/teststore_charger65' },
    { reference: 'shopb-20000202#1', title: 'コーヒー豆 500g', purchased: '2026-12-18', currency: 'JPY', total: '3000', quantity: 2, order_id: 'shopb-20000202', seller: '珈琲問屋B', status: '注文確認中', photo_url: 'https://item-shopping.c.yimg.jp/i/j/shopb_coffee500', shipping: '600', discount: '300' },
    { reference: 'teststore-10000088#1', title: 'ノート A5', purchased: '2026-11-02', currency: 'JPY', total: '990', quantity: 3, order_id: 'teststore-10000088', seller: 'テストストア', status: '発送済み', shipping: '0' },
    { reference: 'shopc-30000003#1', title: '折りたたみ傘', purchased: '2025-07-07', currency: 'JPY', total: '2200', quantity: 1, order_id: 'shopc-30000003', seller: 'かさ専門店', status: 'キャンセル済み', shipping: '550' },
  ]);
  assert.deepEqual(visited, [
    '/order-history/list',
    '/order-history/list?firstorder=4',
    '/order-history/list?year=2026&keyword=',
    '/order-history/list?year=2025&keyword=',
    '/order-history/list?year=2024&keyword=',
  ]);
  // Orders repeated in a year view are not fetched twice; the unaccepted order has no details yet.
  assert.deepEqual(fetched, ['teststore-10000101', 'shopb-20000202', 'teststore-10000088', 'shopc-30000003']);
});

test('continues an interrupted sync without reading saved orders again', async () => {
  const all = await run();
  assert.equal(all.status.oldest, '2024-01-01');
  assert.equal(all.orders.length, all.fetched.length);
  const resumed = await run({ saved: all.orders.slice(1).map((o) => [o.key, []]) });
  assert.deepEqual(resumed.fetched, [all.orders[0].key]);
  assert.equal(resumed.status.done, all.status.done);
});

test('renews the session with a page load when a details request is sent to the login host', async () => {
  const [renewed, usual] = [await run({ expired: true }), await run()];
  assert.deepEqual(renewed.lines, usual.lines);
  assert.deepEqual(renewed.fetched, usual.fetched);
  assert.deepEqual(renewed.visited, usual.visited);
});

test('stops at the since date without fetching older order details', async () => {
  const { lines, fetched, visited } = await run({ since: '2026-12-01' });
  assert.deepEqual(lines.map((l) => l.reference), ['teststore-10000101#1', 'teststore-10000101#2', 'shopb-20000202#1']);
  assert.deepEqual(fetched, ['teststore-10000101', 'shopb-20000202']);
  assert.ok(!visited.some((v) => /year=202[45]/.test(v)));
});

test('reports a signed-out history page as an authentication failure', async () => {
  const signedOut = page(`<h1>注文履歴</h1><p>ご注文の履歴を見るにはログインが必要です</p>
    <a href="https://login.yahoo.co.jp/config/login?.src=shp&.done=${encodeURIComponent(START)}">ログインする</a>`);
  await assert.rejects(run({ listPages: { '/order-history/list': signedOut } }), /Store authentication required/);
  const tab = await browser.newPage();
  try {
    for (const [content, expected] of [
      [lists['/order-history/list'], true],
      [page('<p>注文履歴はありません</p>'), true],
      [signedOut, false],
      [page(''), false],
    ]) {
      await tab.setContent(content);
      assert.equal(await tab.evaluate(yahoo.signedIn), expected);
    }
  } finally {
    await tab.close();
  }
});

test('rejects an unrecognized history layout', async () => {
  const redesigned = page('<section class="OrderHistory"><article>2026/12/20 テストストア</article></section>');
  await assert.rejects(run({ listPages: { '/order-history/list': redesigned } }), /unrecognized order history layout/);
});

test('rejects details whose lines do not add up to the order subtotal', async () => {
  const partial = { ...detailFixtures['teststore-10000101'] };
  partial.lines = partial.lines.slice(0, 1);
  await assert.rejects(
    run({ detailPages: { ...detailFixtures, 'teststore-10000101': partial } }),
    /item lines total 1980 but the order subtotal is 6360/,
  );
});

test('rejects a line without a price', async () => {
  const broken = { ...detailFixtures['shopb-20000202'], lines: [{ name: 'コーヒー豆 500g', num: 2 }] };
  await assert.rejects(run({ detailPages: { ...detailFixtures, 'shopb-20000202': broken } }), /line 1 has no price/);
});

test('rejects an accepted order without a details form', async () => {
  const noForm = order({ oid: 'teststore-10000101', status: '発送済み', store: stores.teststore, form: false });
  const listPages = { ...lists, '/order-history/list': list([group('2026年12月20日', [noForm])], { count: 1 }) };
  await assert.rejects(run({ listPages }), /order teststore-10000101 has no details link/);
});
