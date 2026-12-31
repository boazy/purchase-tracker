const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const rakuten = new Function(
  readFileSync(path.join(__dirname, '..', 'src', 'rakuten.js'), 'utf8') + ';return rakuten',
)();

const START = 'https://order.my.rakuten.co.jp/purchase-history/order-list?page=1';
const LIST = (n) => `https://order.my.rakuten.co.jp/purchase-history/order-list?page=${n}`;
const DETAIL = (order, shop) =>
  `https://order.my.rakuten.co.jp/purchase-history/order-detail?order_number=${order}&shop_id=${shop}`;

let browser;
before(async () => {
  browser = await chromium.launch({ channel: 'chrome', headless: true });
});
after(async () => {
  await browser?.close();
});

const stateScript = (state) =>
  `<script>window.__INITIAL_STATE__ = ${JSON.stringify(state).replace(/</g, '\\u003c')};</script>`;

function listHtml(orders, { page, next, pages, ordersFound, pageSize = 25 }) {
  const pageButtons = Array.from(
    { length: pages },
    (_, i) => `<button class="page-button--1x2Yz${i + 1 === page ? ' page-button-active--9QwEr' : ''}">${i + 1}</button>`,
  ).join('');
  return `<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>購入履歴 - 楽天市場</title>
    ${stateScript({ orderListData: { orderList: orders, ordersFound, pageSize }, user: { isLoggedIn: true } })}
    </head><body><div id="root"><div class="top-content-wrapper--3rYeM"><h1>購入履歴</h1></div>
    <nav class="pagination--2fLkq">
      <button class="navigation-button-left--3Gk1P"><span class="button-label--0aB1c">前へ</span></button>
      ${pageButtons}
      <button class="navigation-button-right--1pF0s"><span class="${next ? 'button-label-active--Y7tTq' : 'button-label-inactive--Ho2Mn'}">次へ</span></button>
    </nav></div></body></html>`;
}

function listOrder(orderNumber, orderDate, shopName, items, orderDetailsUrl) {
  return {
    orderNumber,
    orderDate,
    shopName,
    orderDetailsUrl,
    items: items.map(([itemName, itemPrice]) => ({ itemName, itemPrice })),
  };
}

function detailHtml(orderNumber, shopName, created, items, { shippingFee, hideState = false } = {}) {
  const subtotal = items.reduce((sum, [, price, units]) => sum + price * units, 0);
  const state = {
    orderData: {
      orderSummary: { orderNumber, shopName, orderCreationDate: created },
      itemObject: {
        itemList: items.map(([itemName, price, units, itemImagePC]) => ({ itemName, price, units, itemImagePC })),
        totalOrderAmount: subtotal,
        shippingFee,
        paymentAmount: subtotal + (shippingFee || 0),
      },
      actionList: {},
    },
  };
  return `<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>注文詳細 - 楽天市場</title>
    ${stateScript(state)}${hideState ? '<script>delete window.__INITIAL_STATE__;</script>' : ''}
    </head><body><div style="flex:auto"><a href="#"><span>${shopName}</span></a>
    <span>注文日時</span>${created}</div></body></html>`;
}

function booksDetailHtml(items, accounting) {
  return `<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>楽天ブックス: ご注文内容</title></head><body>
    <p class="order-info__date">注文日：2024年11月20日(水) 21:05</p>
    <ul>${items
      .map(
        ([title, price, qty, photo]) => `<li class="item">${photo ? `<div class="item-image"><a class="item-image__link" href="#"><img src="${photo}" alt=""></a></div>` : ''}<div class="item-detail">
          <p class="item-detail__title"> ${title} </p>
          <p class="item-detail__price"><span>${price}</span></p>
          <p class="item-detail__order">数量：<span>${qty}</span></p></div></li>`,
      )
      .join('')}</ul>
    <div class="receipt-table__accounting">${accounting
      .map(([label, value]) => `<div class="receipt-table__row"><span>${label}</span><span>${value}</span></div>`)
      .join('')}</div></body></html>`;
}

async function run(routes, since = null, saved) {
  const record = recorder(saved);
  const context = await browser.newContext();
  const page = await context.newPage();
  const visited = [];
  const emitted = [];
  try {
    await rakuten({
      progress: record.progress,
      page,
      start: START,
      since,
      visit: async (url) => {
        visited.push(url);
        const html = routes[url];
        if (html === undefined) throw new Error(`unexpected visit ${url}`);
        // setContent alone retains the preceding document's window globals.
        await page.goto('about:blank');
        await page.setContent(html);
      },
      emit: async (record) => {
        emitted.push(record);
      },
    });
    return { visited, emitted, orders: record.orders(), status: record.finished() };
  } finally {
    await context.close();
  }
}

const BOOKS_URL = 'https://books.rakuten.co.jp/mypage/delivery/status?order_number=213310-20241120-0123456789';
const BIC_URL = 'https://biccamera.rakuten.co.jp/c/mypage/order/?order_number=269553-20240301-0000123';
const BIC_DETAIL =
  'https://order.my.rakuten.co.jp/purchase-history?order_number=269553-20240301-0000123&shop_id=269553&act=detail_page_view';

function historyRoutes() {
  const page1 = [
    listOrder('123456-20241231-0000001', '2024-12-31T15:30:00Z', 'くらしの杜', [['今治タオル', '1,650']], DETAIL('123456-20241231-0000001', '111')),
    listOrder('234567-20241215-0000002', '2024-12-15T10:00:00+09:00', 'ＡＢＣマート楽天市場店', [['スニーカー', 8800], ['靴下', 550]], DETAIL('234567-20241215-0000002', '222')),
    listOrder('213310-20241120-0123456789', '2024-11-20T21:05:00+09:00', '楽天ブックス', [['本', 1980]], BOOKS_URL),
  ];
  const page2 = [
    listOrder('269553-20240301-0000123', '2024/03/01', '楽天ビック', [['イヤホン', 12800]], BIC_URL),
    listOrder('345678-20231010-0000003', '2023年10月10日', 'お米の店', [['新米 5kg', 3980]], DETAIL('345678-20231010-0000003', '333')),
  ];
  return {
    [LIST(1)]: listHtml(page1, { page: 1, next: true, pages: 2, ordersFound: 5, pageSize: 3 }),
    [LIST(2)]: listHtml(page2, { page: 2, next: false, pages: 2, ordersFound: 5, pageSize: 3 }),
    [DETAIL('123456-20241231-0000001', '111')]: detailHtml('123456-20241231-0000001', 'くらしの杜', '2025/01/01(水) 00:30', [['今治タオル フェイスタオル ２枚組', 1650, 1]], { shippingFee: 0 }),
    [DETAIL('234567-20241215-0000002', '222')]: detailHtml('234567-20241215-0000002', 'ＡＢＣマート楽天市場店', '2024/12/15(日) 10:00', [['スニーカー 26.0cm', 8800, 1], ['靴下 3足組', 550, 2, 'https://thumbnail.image.rakuten.co.jp/@0_mall/abc/cabinet/sox.jpg?_ex=168x168']], { shippingFee: 660, hideState: true }),
    [BOOKS_URL]: booksDetailHtml([['ＪａｖａＳｃｒｉｐｔ本格入門', '3,278円', '２', '//tshop.r10s.jp/book/cabinet/4436/4560470094436.jpg?downsize=130:*']], [['商品合計金額（税込）', '6,556円'], ['送料', '無料'], ['総合計', '6,556円']]),
    [BIC_DETAIL]: detailHtml('269553-20240301-0000123', '楽天ビック', '2024/03/01(金) 12:00', [['ワイヤレスイヤホン', 12800, 1]], { shippingFee: 0 }),
    [DETAIL('345678-20231010-0000003', '333')]: detailHtml('345678-20231010-0000003', 'お米の店', '2023/10/10(火) 08:00', [['新米 5kg', '3,980円', '1']], { shippingFee: '990円' }),
  };
}

test('walks every list page and emits one record per purchased line', async () => {
  const { visited, emitted } = await run(historyRoutes());

  assert.deepEqual(visited, [
    LIST(1),
    DETAIL('123456-20241231-0000001', '111'),
    DETAIL('234567-20241215-0000002', '222'),
    BOOKS_URL,
    LIST(2),
    BIC_DETAIL,
    DETAIL('345678-20231010-0000003', '333'),
  ]);
  assert.deepEqual(emitted, [
    {
      reference: '123456-20241231-0000001#1',
      title: '今治タオル フェイスタオル 2枚組',
      purchased: '2025-01-01',
      currency: 'JPY',
      total: '1650',
      quantity: 1,
      order_id: '123456-20241231-0000001',
      seller: 'くらしの杜',
      shipping: '0',
    },
    {
      reference: '234567-20241215-0000002#1',
      title: 'スニーカー 26.0cm',
      purchased: '2024-12-15',
      currency: 'JPY',
      total: '8800',
      quantity: 1,
      order_id: '234567-20241215-0000002',
      seller: 'ABCマート楽天市場店',
    },
    {
      reference: '234567-20241215-0000002#2',
      title: '靴下 3足組',
      purchased: '2024-12-15',
      currency: 'JPY',
      total: '1100',
      quantity: 2,
      order_id: '234567-20241215-0000002',
      seller: 'ABCマート楽天市場店',
      photo_url: 'https://thumbnail.image.rakuten.co.jp/@0_mall/abc/cabinet/sox.jpg?_ex=256x256',
    },
    {
      reference: '213310-20241120-0123456789#1',
      title: 'JavaScript本格入門',
      purchased: '2024-11-20',
      currency: 'JPY',
      total: '6556',
      quantity: 2,
      order_id: '213310-20241120-0123456789',
      seller: '楽天ブックス',
      photo_url: 'https://tshop.r10s.jp/book/cabinet/4436/4560470094436.jpg?downsize=256:*',
      shipping: '0',
    },
    {
      reference: '269553-20240301-0000123#1',
      title: 'ワイヤレスイヤホン',
      purchased: '2024-03-01',
      currency: 'JPY',
      total: '12800',
      quantity: 1,
      order_id: '269553-20240301-0000123',
      seller: '楽天ビック',
      shipping: '0',
    },
    {
      reference: '345678-20231010-0000003#1',
      title: '新米 5kg',
      purchased: '2023-10-10',
      currency: 'JPY',
      total: '3980',
      quantity: 1,
      order_id: '345678-20231010-0000003',
      seller: 'お米の店',
      shipping: '990',
    },
  ]);
});

test('since is inclusive and stops paging once older orders appear', async () => {
  const { visited, emitted } = await run(historyRoutes(), '2024-12-15');

  assert.deepEqual(visited, [LIST(1), DETAIL('123456-20241231-0000001', '111'), DETAIL('234567-20241215-0000002', '222')]);
  assert.deepEqual(
    emitted.map((r) => r.reference),
    ['123456-20241231-0000001#1', '234567-20241215-0000002#1', '234567-20241215-0000002#2'],
  );
});

test('continues an interrupted sync without reading saved orders again', async () => {
  const all = await run(historyRoutes());
  assert.ok(all.orders.length > 2);
  const [first, ...rest] = all.orders;
  const resumed = await run(historyRoutes(), null, [[first.key, []]]);
  assert.deepEqual(resumed.orders.map((o) => o.key), rest.map((o) => o.key));
  assert.equal(resumed.visited.length, all.visited.length - 1);
  assert.equal(resumed.status.done, all.status.done);
  assert.equal(resumed.status.resumed, 1);
});

test('since older than every order still reads the whole history', async () => {
  const { emitted } = await run(historyRoutes(), '2023-10-10');
  assert.equal(emitted.length, 6);
  assert.equal(emitted.at(-1).purchased, '2023-10-10');
});

test('fails closed when a detail page lacks the order data', async () => {
  const routes = historyRoutes();
  routes[DETAIL('234567-20241215-0000002', '222')] =
    '<!doctype html><html><body><h1>ただいまアクセスが集中しています</h1></body></html>';
  await assert.rejects(run(routes), /234567-20241215-0000002 detail page has no item list/);
});

test('recognizes a signed-in order list', async () => {
  const context = await browser.newContext();
  try {
    const empty = listHtml([], { page: 1, next: false, pages: 1, ordersFound: 0 });
    for (const [html, expected] of [
      [historyRoutes()[LIST(1)], true],
      [empty, true],
      [empty.replace('</head>', '<script>delete window.__INITIAL_STATE__;</script></head>'), true],
      [`<html><head>${stateScript({ user: { isLoggedIn: false } })}</head><body>ログイン</body></html>`, false],
      ['<html><body>楽天会員ログイン</body></html>', false],
    ]) {
      const page = await context.newPage();
      await page.setContent(html);
      assert.equal(await page.evaluate(rakuten.signedIn), expected);
    }
  } finally {
    await context.close();
  }
});

test('fails closed when the list page layout is unknown', async () => {
  const routes = { [LIST(1)]: '<!doctype html><html><body><div class="order-card">注文番号：123</div></body></html>' };
  await assert.rejects(run(routes), /order list page 1 has no orderListData.orderList/);
});

test('fails closed on an order whose detail page is on an unsupported site', async () => {
  const routes = historyRoutes();
  routes[LIST(1)] = listHtml(
    [listOrder('987654-20241201-0000009', '2024-12-01T09:00:00+09:00', 'Rakuten Fashion', [['シャツ', 4990]], 'https://brandavenue.rakuten.co.jp/mypage/order/987654')],
    { page: 1, next: false, pages: 1, ordersFound: 1 },
  );
  await assert.rejects(run(routes), /unsupported detail host brandavenue\.rakuten\.co\.jp/);
});

test('fails closed when the next page is empty but more orders were reported', async () => {
  const routes = historyRoutes();
  routes[LIST(2)] = listHtml([], { page: 2, next: false, pages: 2, ordersFound: 5, pageSize: 3 });
  await assert.rejects(run(routes), /page 2 is empty but 5 orders were reported/);
});

test('fails closed on a quantity it cannot read', async () => {
  const routes = historyRoutes();
  routes[DETAIL('123456-20241231-0000001', '111')] = detailHtml(
    '123456-20241231-0000001',
    'くらしの杜',
    '2025/01/01(水) 00:30',
    [['今治タオル', 1650, -1]],
  );
  await assert.rejects(run(routes), /invalid quantity of order 123456-20241231-0000001 line 1/);
});

test('skips an item the shop set to zero and keeps the rest of the order', async () => {
  const routes = historyRoutes();
  routes[DETAIL('123456-20241231-0000001', '111')] = detailHtml(
    '123456-20241231-0000001',
    'くらしの杜',
    '2025/01/01(水) 00:30',
    [['今治タオル', 1650, 0], ['バスマット', 2000, 1]],
    { shippingFee: 500 },
  );
  const { emitted } = await run(routes);
  const lines = emitted.filter((line) => line.order_id === '123456-20241231-0000001');
  assert.deepEqual(lines.map(({ reference, total, shipping }) => [reference, total, shipping]), [['123456-20241231-0000001#2', '2000', '500']]);
});
