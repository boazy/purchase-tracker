const { test, before, after } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { recorder } = require('./progress.cjs');

const mercari = new Function(readFileSync(path.join(__dirname, '..', 'src', 'mercari.js'), 'utf8') + ';return mercari')();

const START = 'https://jp.mercari.com/mypage/purchases';

let browser;
before(async () => { browser = await chromium.launch({ channel: 'chrome', headless: true }); });
after(async () => { await browser?.close(); });

const page = (title, body) => `<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>${title} - メルカリ</title>
<style>body{margin:0;font-family:sans-serif} .entry{display:block;height:500px} mer-row{display:flex;gap:8px}</style></head><body>${body}</body></html>`;

// A list entry as Mercari renders it: thumbnail, name, date and a status label inside the transaction link.
const entry = ({ id, title, date, status }) => `<li><a class="entry" href="/transaction/${id}" data-testid="item-cell">
  <img alt="" width="60" height="60"><div><span>${title}</span></div><div><span>${date}</span></div><div><span class="status">${status}</span></div></a></li>`;

const IN_PROGRESS = [
  { id: 'm10000000001', title: 'ワイヤレスイヤホン 美品', date: '2026/12/20 10:15', status: '発送されました' },
  { id: 'm10000000002', title: '文庫本 3冊セット', date: '2026/12/28 21:03', status: '発送待ち' },
];
const COMPLETED = [
  [
    { id: 'm20000000001', title: 'レインジャケット M', date: '2026/12/05 08:00', status: '取引完了' },
    { id: 'm20000000002', title: 'キャンセルされた皿', date: '2026/11/30 12:00', status: 'キャンセル' },
  ],
  [
    { id: 'm20000000003', title: 'ゲームソフト', date: '2026/06/14 09:00', status: '取引完了' },
    { id: 'm20000000004', title: 'マグカップ 2個', date: '2026/01/10 18:30', status: '取引完了' },
  ],
  [
    { id: 'm20000000005', title: '古いカメラ', date: '2025/11/02 13:00', status: '取引完了' },
  ],
  // Loaded only through the "もっと見る" button after scrolling stops producing entries.
  [
    { id: '2AbCdEfGh', title: 'ハンドクリーム', date: '2025/08/01 11:00', status: '取引完了' },
    { id: '2IjKlMnOp', title: 'リップバーム', date: '2025/08/01 11:00', status: '取引完了' },
  ],
];

// Purchase history with tabs. The in-progress list lives inside a web component's shadow root;
// the completed list loads more entries on scroll with a spinner, then via a "もっと見る" button.
function listPage(inProgress = IN_PROGRESS, completed = COMPLETED) {
  return page('購入した商品', `<h1>購入した商品</h1>
<div role="tablist"><button role="tab" aria-selected="true">取引中</button><button role="tab">過去の取引</button></div>
<main id="panel"></main>
<script>
const inProgress = ${JSON.stringify(inProgress.map(entry))};
const batches = ${JSON.stringify(completed.map(batch => batch.map(entry).join('')))};
customElements.define('mer-list', class extends HTMLElement {
  connectedCallback() { this.shadowRoot ?? this.attachShadow({mode: 'open'}); this.shadowRoot.innerHTML = '<ul><slot></slot>' + this.dataset.items + '</ul>'; }
});
const panel = document.getElementById('panel');
let loaded = 0, loading = false;
function showInProgress() {
  panel.innerHTML = inProgress.length ? '' : '<p>取引中の商品はありません</p>';
  if (inProgress.length) { const list = document.createElement('mer-list'); list.dataset.items = inProgress.join(''); panel.append(list); }
}
function more() {
  loading = true;
  const spinner = document.createElement('div'); spinner.className = 'merLoading'; spinner.textContent = '読み込み中'; panel.append(spinner);
  setTimeout(() => {
    spinner.remove();
    document.getElementById('list').insertAdjacentHTML('beforeend', batches[loaded++]);
    loading = false;
    if (loaded === batches.length - 1) panel.insertAdjacentHTML('beforeend', '<button id="more" type="button">もっと見る</button>');
    if (loaded === batches.length) document.getElementById('more')?.remove();
  }, 400);
}
function showCompleted() {
  loaded = 0;
  panel.innerHTML = batches.length && batches[0] ? '<ul id="list"></ul>' : '<p>過去の取引はありません</p>';
  if (batches.length && batches[0]) { document.getElementById('list').innerHTML = batches[loaded++]; }
}
document.querySelectorAll('[role=tab]').forEach((tab, i) => tab.addEventListener('click', () => setTimeout(i ? showCompleted : showInProgress, 150)));
addEventListener('scroll', () => {
  if (loading || !document.getElementById('list') || loaded >= batches.length - 1) return;
  if (innerHeight + scrollY >= document.documentElement.scrollHeight - 50) more();
});
panel.addEventListener('click', e => { if (e.target.id === 'more' && !loading) more(); });
showInProgress();
</script>`);
}

const rows = (pairs) => pairs.map(([label, value]) => `<div class="row"><dt>${label}</dt><dd>${value}</dd></div>`).join('');

// C2C transaction page: status banner, progress stepper listing every step, item block and transaction info.
function detail({ id, title, status, rows: info, seller = 'たなか商店', photo }) {
  return page('取引画面', `<section><p class="banner">${status}</p>
<ol class="stepper"><li>購入</li><li>発送</li><li>受取評価</li><li>取引完了</li></ol>
<a href="/item/${id}"><img alt="" width="80" height="80"${photo ? ` src="${photo}"` : ''}><p>${title}</p></a>
<div class="seller"><h3>出品者情報</h3><img alt="" width="20" height="20" src="https://static.mercdn.net/members/webp/128.jpg"><p>${seller}</p><p>(128)</p></div>
<dl>${rows(info)}</dl>
<a href="/item/m99999999999"><p>この出品者のおすすめ</p></a></section>`);
}

// The same detail rendered by web components: labels in shadow DOM, values slotted from light DOM.
function shadowDetail({ id, title, info }) {
  return page('取引画面', `<script>
customElements.define('mer-row', class extends HTMLElement {
  constructor() { super(); this.attachShadow({mode: 'open'}).innerHTML = '<span part="label"></span><slot></slot>'; }
  connectedCallback() { this.shadowRoot.querySelector('span').textContent = this.getAttribute('label'); }
});
</script><p>出品者の発送をお待ちください</p><a href="/item/${id}"><mer-row label="">${title}</mer-row></a>
${info.map(([label, value]) => `<mer-row label="${label}"><span>${value}</span></mer-row>`).join('')}`);
}

// Mercari Shops order: one detail page for the whole order, reachable from each product's list entry.
const shopsOrder = page('注文詳細', `<h2>注文詳細</h2><p>商品が発送されました</p>
<ul>
  <li class="product"><a href="/shops/product/PrA1"><img alt="" src="https://assets.mercari-shops-static.com/-/small/plain/PrA1.jpg@jpg"></a><div><a href="/shops/product/PrA1">ハンドクリーム 50g</a><p>¥1,200</p><p>数量: 2</p></div></li>
  <li class="product"><a href="/shops/product/PrB2"><img alt=""></a><div><a href="/shops/product/PrB2">リップバーム</a><p>¥800</p><p>数量: 1</p></div></li>
</ul>
<dl>${rows([['ショップ名', 'こすめ工房'], ['注文番号', 'ORD7Q2X9'], ['購入日時', '2025年8月1日 11:00'], ['送料', '¥500'], ['支払い金額', '¥3,700']])}</dl>`);

function site() {
  return {
    '/mypage/purchases': listPage(),
    '/transaction/m10000000001': detail({ id: 'm10000000001', title: 'ワイヤレスイヤホン 美品', status: '出品者が商品を発送しました',
      rows: [['商品代金', '¥1,500'], ['支払い手数料', '¥100'], ['配送料の負担', '送料込み(出品者負担)'], ['クーポン', '利用なし'],
        ['ポイント使用', 'P200'], ['支払い金額', '¥1,400'], ['購入日時', '2026年12月20日 10:15'], ['商品ID', 'm10000000001']] }),
    '/transaction/m10000000002': shadowDetail({ id: 'm10000000002', title: '文庫本 3冊セット',
      info: [['商品代金', '¥900'], ['支払い金額', '¥900'], ['購入日時', '2026/12/28 21:03']] }),
    '/transaction/m20000000001': detail({ id: 'm20000000001', title: 'レインジャケット M', status: '取引が完了しました',
      photo: 'https://static.mercdn.net/thumb/item/webp/m20000000001_1.jpg',
      rows: [['商品代金', '<div>¥</div><div>3,000</div>'], ['クーポン利用', '<div>¥</div><div>300</div>'], ['送料', '送料込み(出品者負担)'], ['支払い金額', '¥2,700'], ['購入日時', '2026年12月5日 08:00'], ['受取日時', '2026年12月8日 19:40']] }),
    '/transaction/m20000000002': detail({ id: 'm20000000002', title: 'キャンセルされた皿', status: 'この取引はキャンセルされました',
      rows: [['商品代金', '¥700'], ['購入日時', '2026年11月30日 12:00']] }),
    '/transaction/m20000000003': detail({ id: 'm20000000003', title: 'ゲームソフト', status: '取引が完了しました',
      rows: [['商品代金', '¥4,200'], ['購入日時', '2026年6月14日 09:00']] }),
    '/transaction/m20000000004': detail({ id: 'm20000000004', title: 'マグカップ 2個', status: '取引が完了しました',
      rows: [['商品代金', '¥1,800'], ['配送料', '¥210'], ['購入日時', '2026年1月10日 18:30']] }),
    '/transaction/m20000000005': detail({ id: 'm20000000005', title: '古いカメラ', status: '取引が完了しました',
      rows: [['商品代金', '¥12,000'], ['購入日時', '2025年11月2日 13:00']] }),
    '/transaction/2AbCdEfGh': shopsOrder,
    '/transaction/2IjKlMnOp': shopsOrder,
  };
}

async function harvest(pages, { since = null, start = START, saved } = {}) {
  const record = recorder(saved);
  const context = await browser.newContext({ viewport: { width: 1280, height: 720 } });
  try {
    const tab = await context.newPage();
    await tab.route('**/*', route => {
      const u = new URL(route.request().url());
      if (u.hostname !== 'jp.mercari.com') return route.abort();
      const body = pages[u.pathname];
      return route.fulfill({ status: body ? 200 : 404, contentType: 'text/html; charset=utf-8', body: body ?? 'not found' });
    });
    const visited = [];
    const visit = async url => {
      const next = new URL(url, start);
      assert.equal(next.origin, 'https://jp.mercari.com');
      visited.push(next.pathname);
      const response = await tab.goto(next.href, { waitUntil: 'domcontentloaded' });
      assert.ok(response.ok(), `fixture missing for ${next.pathname}`);
    };
    await tab.goto(start, { waitUntil: 'domcontentloaded' });
    const lines = [];
    const seen = new Set(record.progress.references);
    const emit = async line => {
      if (!line.reference || seen.has(line.reference)) throw Error('Missing or repeated order line');
      seen.add(line.reference);
      record.progress.add(line);
      if (!since || line.purchased >= since) lines.push(line);
    };
    await mercari({ page: tab, start, visit, emit, since, progress: record.progress });
    return { lines: lines.map(l => JSON.parse(JSON.stringify(l))).sort((a, b) => a.reference.localeCompare(b.reference)), visited, orders: record.orders(), status: record.finished() };
  } finally {
    await context.close();
  }
}

test('collects every purchased line across tabs, infinite scroll, load-more and Shops orders', async () => {
  const { lines, visited } = await harvest(site());
  assert.deepEqual(lines, [
    { purchased: '2026-12-20', currency: 'JPY', order_id: 'm10000000001', status: 'shipped', seller: 'たなか商店',
      reference: 'm10000000001', title: 'ワイヤレスイヤホン 美品', quantity: 1, total: '1500', paid: '1400', fee: '100', shipping: '0' },
    { purchased: '2026-12-28', currency: 'JPY', order_id: 'm10000000002', status: 'awaiting shipment',
      reference: 'm10000000002', title: '文庫本 3冊セット', quantity: 1, total: '900', paid: '900' },
    { purchased: '2026-12-05', currency: 'JPY', order_id: 'm20000000001', status: 'completed', delivered: '2026-12-08', seller: 'たなか商店',
      reference: 'm20000000001', title: 'レインジャケット M', quantity: 1, total: '3000', paid: '2700', shipping: '0', discount: '300',
      photo_url: 'https://static.mercdn.net/thumb/item/webp/m20000000001_1.jpg' },
    { purchased: '2026-06-14', currency: 'JPY', order_id: 'm20000000003', status: 'completed', seller: 'たなか商店',
      reference: 'm20000000003', title: 'ゲームソフト', quantity: 1, total: '4200' },
    { purchased: '2026-01-10', currency: 'JPY', order_id: 'm20000000004', status: 'completed', seller: 'たなか商店',
      reference: 'm20000000004', title: 'マグカップ 2個', quantity: 1, total: '1800', shipping: '210' },
    { purchased: '2025-11-02', currency: 'JPY', order_id: 'm20000000005', status: 'completed', seller: 'たなか商店',
      reference: 'm20000000005', title: '古いカメラ', quantity: 1, total: '12000' },
    { purchased: '2025-08-01', currency: 'JPY', order_id: 'ORD7Q2X9', status: 'completed', seller: 'こすめ工房',
      reference: 'ORD7Q2X9:PrA1', title: 'ハンドクリーム 50g', quantity: 2, total: '2400',
      photo_url: 'https://assets.mercari-shops-static.com/-/small/plain/PrA1.jpg@jpg' },
    { purchased: '2025-08-01', currency: 'JPY', order_id: 'ORD7Q2X9', status: 'completed', seller: 'こすめ工房',
      reference: 'ORD7Q2X9:PrB2', title: 'リップバーム', quantity: 1, total: '800' },
  ].sort((a, b) => a.reference.localeCompare(b.reference)));
  assert.ok(!visited.includes('/transaction/m20000000002'), 'cancelled transactions are not opened');
});

test('stops loading and skips transactions listed before the cutoff', async () => {
  const { lines, visited } = await harvest(site(), { since: '2026-06-14' });
  assert.deepEqual(lines.map(l => l.reference), ['m10000000001', 'm10000000002', 'm20000000001', 'm20000000003']);
  assert.ok(!visited.includes('/transaction/m20000000004'));
  assert.ok(!visited.some(p => p.startsWith('/transaction/2')), 'entries behind the load-more button are never loaded');
});

test('continues after any interruption without reading or repeating saved orders', async () => {
  const all = await harvest(site());
  for (let count = 1; count <= all.orders.length; count++) {
    const saved = all.orders.slice(0, count).map(o => [o.key, o.lines.map(l => l.reference)]);
    const rest = await harvest(site(), { saved });
    assert.equal(rest.visited.length, all.visited.length - count);
    assert.equal(rest.status.done, all.status.done);
    // A multi-product order can be reached from several entries, on either side of the interruption.
    assert.equal(rest.lines.length + saved.flatMap(([, refs]) => refs).length, all.lines.length);
  }
});

test('rejects a start page other than the purchase history', async () => {
  const pages = site();
  pages['/mypage/listings'] = listPage();
  await assert.rejects(harvest(pages, { start: 'https://jp.mercari.com/mypage/listings' }), /purchase history/);
});

test('waits for transaction details that appear in stages after the page loads', async () => {
  const pages = site();
  const info = [['商品代金', '¥4,200'], ['購入日時', '2026年6月14日 09:00']];
  const stage = shown => detail({ id: 'm20000000003', title: 'ゲームソフト', status: '取引が完了しました', rows: shown })
    .replace(/^[\s\S]*?(<section>[\s\S]*<\/section>)[\s\S]*$/, '$1');
  pages['/transaction/m20000000003'] = page('取引画面', `<div id="late"></div><script>
    const show = html => { document.getElementById('late').innerHTML = html; };
    setTimeout(() => show(${JSON.stringify(stage(info.slice(1)))}), 1200);
    setTimeout(() => show(${JSON.stringify(stage(info))}), 1300);
  </script>`);
  const { lines } = await harvest(pages, { since: '2026-06-14' });
  const line = lines.find(l => l.reference === 'm20000000003');
  assert.equal(line.purchased, '2026-06-14');
  assert.equal(line.total, '4200');
});

test('treats a transaction without a purchase date as a layout error', async () => {
  const pages = site();
  pages['/transaction/m20000000003'] = detail({ id: 'm20000000003', title: 'ゲームソフト', status: '取引が完了しました', rows: [['商品代金', '¥4,200']] });
  await assert.rejects(harvest(pages), /m20000000003 has no purchase date/);
});

test('treats a transaction without a price as a layout error', async () => {
  const pages = site();
  pages['/transaction/m10000000001'] = detail({ id: 'm10000000001', title: 'x', status: '発送されました', rows: [['購入日時', '2026年12月20日']] });
  await assert.rejects(harvest(pages), /m10000000001 has no item price/);
});

test('recognizes a signed-in purchase list', async () => {
  const tab = await browser.newPage();
  try {
    let body;
    await tab.route('**/*', route => route.fulfill({ contentType: 'text/html; charset=utf-8', body }));
    for (const [html, url, expected] of [
      [listPage(), START, true],
      [listPage([], []), START, true],
      [page('メルカリ', '<div class="skeleton"></div>'), START, false],
      [page('ログイン', '<p>取引中の商品はありません</p>'), 'https://jp.mercari.com/signin', false],
    ]) {
      body = html;
      await tab.goto(url);
      assert.equal(await tab.evaluate(mercari.signedIn), expected);
    }
  } finally {
    await tab.close();
  }
});

test('accepts an empty history and rejects an unrecognised list', async () => {
  const empty = { '/mypage/purchases': listPage([], []) };
  assert.deepEqual((await harvest(empty)).lines, []);
  const unknown = { '/mypage/purchases': page('購入した商品', '<h1>購入した商品</h1><div class="grid"></div>') };
  await assert.rejects(harvest(unknown), /unknown list layout/);
});
