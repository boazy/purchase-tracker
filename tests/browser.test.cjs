const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { allowed, cookies, session } = require('../src/browser.cjs');

const host = 'www.amazon.co.jp';
const start = 'https://www.amazon.co.jp/your-orders/orders';

test('order links retain identifiers, not bearer or tracking parameters', () => {
  const orderLink = new Function(fs.readFileSync(path.join(__dirname,'../src/links.js'),'utf8')+';return orderLink')();
  const purchase = `https://${host}/your-orders/order-details?orderID=123`;
  assert.equal(orderLink(purchase+'&ref=history&token=private#private',[host]),purchase);
  assert.equal(orderLink('https://order.my.rakuten.co.jp/purchase-history?order_number=12&shop_id=42&act=detail_page_view&session=test',['order.my.rakuten.co.jp']),
    'https://order.my.rakuten.co.jp/purchase-history?order_number=12&shop_id=42&act=detail_page_view');
  assert.throws(()=>orderLink('https://unrelated.example/orders/1',[host]));
});

test('only the selected store receives exported cookies', () => {
  const exported = [
    {domain:'.amazon.co.jp',name:'lang',value:'ja'},
    {domain:'.amazon.co.jp',name:'expired',value:'old',expirationDate:1},
    {domain:'example.org',name:'other',value:'no'}
  ];
  for (const text of [JSON.stringify(exported), JSON.stringify({cookies:exported}),
      '# Netscape HTTP Cookie File\n#HttpOnly_.amazon.co.jp\tTRUE\t/\tTRUE\t0\tlang\tja\n']) {
    const result = cookies(text,[host]);
    assert.equal(result.length,1);
    assert.equal(result[0].domain,'.amazon.co.jp');
    assert.equal(result[0].value,'ja');
    assert.equal(result[0].secure,true);
  }
  assert.throws(()=>cookies('{invalid',[host]),/^Error: Cookie file is not valid JSON$/);
  assert.throws(()=>cookies(JSON.stringify(exported),['example.com']));
  const scoped = [{domain:'amazon.co.jp',name:'parent-only',value:'x'},{domain:host,name:'exact',value:'y'}];
  assert.deepEqual(cookies(JSON.stringify(scoped),[host]).map(c=>c.name),['exact']);
  for (const url of ['http://www.amazon.co.jp/', 'https://www.amazon.co.jp.evil.net/', 'https://example.org@www.amazon.co.jp/', 'https://www.amazon.co.jp:1234/']) assert.equal(allowed(url,[host]),false);
});

test('a headless sync restores local session state, blocks login redirects and leaves the saved profile intact', async t => {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(),'purchases-session-'));
  t.after(()=>fs.rmSync(profile,{recursive:true,force:true}));
  // __Host- cookies are rejected by Chrome unless they stay bound to the exact host.
  const copied=JSON.stringify([{domain:host,name:'__Host-lang',value:'ja'},{domain:'.amazon.co.jp',name:'shared',value:'1'}]);
  const launch=chromium.launch.bind(chromium);
  let signedIn=true;
  let reply;
  // Intercept HTTPS in the real browser, without contacting an account.
  t.mock.method(chromium,'launch', async options=>{
    assert.equal(options.headless,true);
    // Playwright passes --no-sandbox unless this is set.
    assert.equal(options.chromiumSandbox,true);
    const browser=await launch(options);
    const create=browser.newContext.bind(browser);
    browser.newContext=async options=>{
      const context=await create(options);
      await context.route('**/*',route=>route.fulfill(reply ?? {contentType:'text/html',body:signedIn?'<main>Orders</main>':'<input type="password">'}));
      return context;
    };
    return browser;
  });
  const options={profile,start,hosts:[host],since:null,login:false};
  const adapter=async ({page,visit})=>{
    assert.deepEqual((await page.evaluate(()=>document.cookie)).split('; ').sort(),['__Host-lang=ja','shared=1']);
    await assert.rejects(visit('https://example.org/orders'),/Unexpected/);
  };
  await session({...options,login:true,cookies:copied},adapter);
  const state=path.join(profile,'session.json');
  assert.equal(fs.statSync(state).mode&0o777,0o600);
  await session(options,adapter);
  const saved=fs.readFileSync(state);
  signedIn=false;
  await assert.rejects(session(options,adapter),/authentication required/);
  await assert.rejects(session({...options,login:true,cookies:copied},adapter),/authentication required/);
  for (const [response,reason] of [
    [{status:503,contentType:'text/html',body:'<main>Sorry</main>'},/error page/],
    [{contentType:'text/html',body:'<input id="captchacharacters">'},/human verification/],
  ]) {
    reply=response;
    await assert.rejects(session({...options,login:true,cookies:copied},adapter),reason);
    // The reason must survive when a page fails midway through reading orders.
    reply=undefined;
    signedIn=true;
    await assert.rejects(session(options,async ({visit})=>{ reply=response; await visit(start); }),reason);
  }
  assert.deepEqual(fs.readFileSync(state),saved);
});
