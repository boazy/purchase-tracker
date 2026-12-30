const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { chromium } = require('playwright-core');
const { setTimeout: sleep } = require('node:timers/promises');
const { allowed, cookies, session } = require('../src/browser.cjs');

const host = 'www.amazon.co.jp';
const start = 'https://www.amazon.co.jp/your-orders/orders';

test('a login key that cannot be exported survives from sign-in to sync', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'purchases-key-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  const launch = chromium.launchPersistentContext.bind(chromium);
  const modes = [];
  t.mock.method(chromium,'launchPersistentContext',async (dir,options)=>{
    modes.push(options.headless);
    const context = await launch(dir,{...options,headless:true});
    await context.route('https://**/*',route=>route.fulfill({contentType:'text/html',body:`<body><script>
      const open=indexedDB.open('auth',1);
      open.onupgradeneeded=()=>open.result.createObjectStore('keys');
      open.onsuccess=async()=>{
        const db=open.result, store=mode=>db.transaction('keys',mode).objectStore('keys');
        const get=()=>new Promise(r=>{const q=store('readonly').get('pair');q.onsuccess=()=>r(q.result)});
        if(new URLSearchParams(location.search).has('sync')) { document.body.id=(await get())?.privateKey instanceof CryptoKey && localStorage.token==='t' ? 'orders' : 'broken'; return; }
        const pair=await crypto.subtle.generateKey({name:'ECDSA',namedCurve:'P-256'},false,['sign','verify']);
        store('readwrite').put(pair,'pair').onsuccess=()=>{ localStorage.token='t'; document.cookie='user=1; path=/; secure'; document.body.id='orders'; };
      };</script>`}));
    return context;
  });
  const adapter = async ({page,visit}) => { await visit(start+'?sync'); await page.waitForSelector('#orders',{timeout:5000}); };
  adapter.deviceKey = true;
  adapter.signedIn = () => !!document.querySelector('#orders');
  const options = {profile:path.join(root,'store'),browser:path.join(root,'browser'),start,hosts:[host],since:null};
  await assert.rejects(session(options,adapter),error=>error.message==='Store authentication required' && /no login key/.test(error.cause));
  await assert.rejects(session({...options,login:true,cookies:'x'},adapter),error=>/outside cookies/.test(error.cause));
  await session({...options,login:true},adapter);
  // Twice, because a sync saves the session again.
  await session(options,adapter);
  await session(options,adapter);
  assert.deepEqual(modes,[false,true,true]);
  // Nothing of the login stays in the browser shared by all stores.
  assert.ok(!fs.readdirSync(path.join(root,'browser','Default','IndexedDB')).some(name=>name.includes(host)));
});

test('order links retain identifiers, not bearer or tracking parameters', () => {
  const orderLink = new Function(fs.readFileSync(path.join(__dirname,'../src/links.js'),'utf8')+';return orderLink')();
  const purchase = `https://${host}/your-orders/order-details?orderID=123`;
  assert.equal(orderLink(purchase+'&ref=history&token=private#private',[host]),purchase);
  assert.equal(orderLink('https://order.my.rakuten.co.jp/purchase-history?order_number=12&shop_id=42&act=detail_page_view&session=test',['order.my.rakuten.co.jp']),
    'https://order.my.rakuten.co.jp/purchase-history?order_number=12&shop_id=42&act=detail_page_view');
  assert.throws(()=>orderLink('https://unrelated.example/orders/1',[host]));
});

test('sign-in extensions reach desktop helpers and stay out of store sessions, which do not mix', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'purchases-signin-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  // A fixed key gives the extension the stable ID the helper must allow.
  const {publicKey} = require('node:crypto').generateKeyPairSync('rsa',{modulusLength:2048});
  const der = publicKey.export({type:'spki',format:'der'});
  const id = [...require('node:crypto').createHash('sha256').update(der).digest('hex').slice(0,32)].map(c=>String.fromCharCode(97+parseInt(c,16))).join('');
  const extension = path.join(root,'extension');
  fs.mkdirSync(extension);
  fs.writeFileSync(path.join(extension,'manifest.json'),JSON.stringify({manifest_version:3,name:'Vault',version:'1',key:der.toString('base64'),permissions:['nativeMessaging']}));
  fs.writeFileSync(path.join(extension,'welcome.html'),'<title>Welcome</title><script src="welcome.js"></script>');
  fs.writeFileSync(path.join(extension,'welcome.js'),'localStorage.vault="vault-secret";');
  const home = path.join(root,'home');
  const helpers = path.join(home,process.platform==='darwin'?'Library/Application Support/Google/Chrome':'.config/google-chrome','NativeMessagingHosts');
  fs.mkdirSync(helpers,{recursive:true});
  const helper = path.join(root,'helper.cjs');
  fs.writeFileSync(helper,`#!${process.execPath}\nconst b=Buffer.from('{"ok":true}');const n=Buffer.alloc(4);n.writeUInt32LE(b.length);process.stdout.write(Buffer.concat([n,b]));process.stdin.resume();`,{mode:0o700});
  fs.writeFileSync(path.join(helpers,'com.example.vault.json'),JSON.stringify({name:'com.example.vault',description:'test',path:helper,type:'stdio',allowed_origins:[`chrome-extension://${id}/`]}));
  t.mock.method(os,'homedir',()=>home);

  const launch = chromium.launchPersistentContext.bind(chromium);
  let context;
  t.mock.method(chromium,'launchPersistentContext',async (dir,options)=>{
    assert.equal(options.headless,false);
    assert.deepEqual(options.ignoreDefaultArgs,['--disable-extensions','--disable-background-networking']);
    assert.equal(options.chromiumSandbox,true);
    context = await launch(dir,{...options,headless:true,args:['--enable-unsafe-extension-debugging']});
    // The same URL shows orders only to a signed-in customer, as real stores do.
    await context.route('https://**/*',async route=>{
      const user = !expired && (await context.cookies(start)).find(c=>c.name==='user');
      if (user) served.push(user.value);
      await route.fulfill({contentType:'text/html',body:user?'<main id="orders">Orders</main>':'<main>Please sign in</main>'});
    });
    opened();
    return context;
  });
  let opened, expired = false, served = [];
  const adapter = {signedIn:()=>!!document.querySelector('#orders')};
  const signIn = async (name,action) => {
    served = [];
    const ready = new Promise(done=>{ opened=done; });
    const saving = session({login:true,profile:path.join(root,name),browser:path.join(root,'browser'),start,hosts:[host],since:null},adapter);
    saving.catch(()=>{});
    if (action) { await ready; await action(); }
    await saving;
  };
  const read = name => fs.readFileSync(path.join(root,name,'session.json'),'utf8');
  const storeTab = async () => {
    for (;;) {
      const tab = context.pages().find(p=>p.url()===start);
      if (tab) { await tab.waitForLoadState(); return tab; }
      await sleep(20);
    }
  };

  await signIn('first',async ()=>{
    const cdp = await context.browser().newBrowserCDPSession();
    assert.equal((await cdp.send('Extensions.loadUnpacked',{path:extension})).id,id);
    // Password managers open a welcome tab after installation.
    const welcome = await context.newPage();
    await welcome.goto(`chrome-extension://${id}/welcome.html`);
    const reply = await welcome.evaluate(()=>new Promise(done=>chrome.runtime.sendNativeMessage('com.example.vault',{},r=>done(r ?? chrome.runtime.lastError.message))));
    assert.deepEqual(reply,{ok:true});
    const tab = await storeTab();
    await tab.evaluate(()=>{ document.cookie='user=first; path=/; max-age=9999; secure'; localStorage.user='first'; });
    await tab.reload().catch(()=>{});
  });
  assert.match(read('first'),/"first"/);
  assert.doesNotMatch(read('first'),/vault-secret|chrome-extension/);

  await signIn('second',async ()=>{
    const tab = await storeTab();
    assert.deepEqual(await tab.evaluate(()=>[document.cookie,localStorage.user]),['',undefined]);
    await tab.evaluate(()=>{ document.cookie='user=second; path=/; max-age=9999; secure'; });
    await tab.reload().catch(()=>{});
  });
  assert.doesNotMatch(read('second'),/first/);

  // Signing in again starts from that account's own saved session, which may still be valid.
  await signIn('first');
  assert.deepEqual(new Set(served),new Set(['first']));
  assert.match(read('first'),/"first"/);
  // Closing every tab cancels without touching the saved session.
  expired = true;
  await assert.rejects(signIn('second',async ()=>{ await storeTab(); for (const tab of context.pages()) await tab.close(); }),/Sign-in window closed/);
  assert.match(read('second'),/"second"/);
  await assert.rejects(signIn('third',async ()=>{ await storeTab(); await context.close(); }),/Sign-in window closed/);
  assert.equal(fs.existsSync(path.join(root,'third','session.json')),false);
});

test('a sign-in is saved only once a store tab has settled on the order history', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'purchases-detect-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  const launch = chromium.launchPersistentContext.bind(chromium);
  const orders = '<main id="orders">Orders</main>';
  const probed = '<script>document.querySelector=new Proxy(document.querySelector,{apply(){ document.title="probed"; }});</script>';
  let context, finishImage;
  const image = new Promise(done=>{ finishImage=done; });
  const pages = {
    '/your-orders/orders':'<main>Welcome</main>',
    '/form':orders+'<input type="password">',
    '/loading':orders+'<img src="/slow.png">',
    '/ap/signin':orders+probed,
    '/p/ug-login-page/login.html':orders+probed,
    '/done':orders,
  };
  const opened = new Promise(done=>t.mock.method(chromium,'launchPersistentContext',async (dir,options)=>{
    context = await launch(dir,{...options,headless:true});
    await context.route('https://**/*',async route=>{
      const u = new URL(route.request().url());
      if (u.pathname==='/slow.png') { await image; return route.fulfill({status:404}).catch(()=>{}); }
      return route.fulfill({contentType:'text/html',headers:{'set-cookie':'user=me; Path=/; Secure; Max-Age=9999'},body:pages[u.pathname] ?? ''});
    });
    done();
    return context;
  }));
  const state = path.join(root,'store','session.json');
  let settled = false;
  const saving = session({login:true,profile:path.join(root,'store'),browser:path.join(root,'browser'),start,hosts:[host],since:null},{signedIn:()=>!!document.querySelector('#orders')});
  saving.then(()=>{ settled=true; },()=>{ settled=true; });
  await opened;
  const tab = await context.newPage();
  for (const url of [`https://${host}/form`,`https://${host}/ap/signin`,`https://${host}/p/ug-login-page/login.html`,'https://unrelated.example/done',`https://${host}/loading`]) {
    await tab.goto(url,{waitUntil:'commit'});
    await sleep(900);
    assert.equal(settled,false,url);
    assert.notEqual(await tab.title(),'probed');
  }
  assert.equal(fs.existsSync(state),false);
  // The page is already showing orders; it counts as soon as it finishes loading, in any tab.
  finishImage();
  const from = Date.now();
  await saving;
  assert.ok(Date.now()-from<5000);
  assert.match(fs.readFileSync(state,'utf8'),/"user"/);
});

test('being signed in to another hosted Shopify shop does not count', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'purchases-shop-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  const shopify = new Function(fs.readFileSync(path.join(__dirname,'../src/shopify.js'),'utf8')+';return shopify')();
  const launch = chromium.launchPersistentContext.bind(chromium);
  let context, opened;
  t.mock.method(chromium,'launchPersistentContext',async (dir,options)=>{
    context = await launch(dir,{...options,headless:true});
    await context.route('https://**/*',route=>{
      const u = new URL(route.request().url());
      const to = target => route.fulfill({contentType:'text/html',body:`<script>location.replace(${JSON.stringify(target)})</script>`});
      if (u.hostname==='shop.example') return to('https://shopify.com/111/account/orders');
      if (u.pathname==='/111/account/orders' && !u.search) return to('https://shopify.com/authentication/111/login');
      return route.fulfill({contentType:'text/html',headers:{'set-cookie':'user=me; Path=/; Secure; Max-Age=9999'},
        body:u.pathname.endsWith('/login')?'<input type="email">':'<a href="/account/orders/1">Order</a>'});
    });
    opened();
    return context;
  });
  for (const [name,start,hosts] of [
    ['hosted','https://shopify.com/111/account/orders',['shopify.com']],
    ['domain','https://shop.example/account',['shop.example','shopify.com','account.shop.example']],
  ]) {
    const ready = new Promise(done=>{ opened=done; });
    let settled = false;
    const saving = session({login:true,profile:path.join(root,name),browser:path.join(root,'browser'),start,hosts,since:null},shopify);
    saving.then(()=>{ settled=true; },()=>{ settled=true; });
    await ready;
    const other = await context.newPage();
    await other.goto('https://shopify.com/222/account/orders');
    assert.equal(await other.evaluate(shopify.signedIn),true);
    await sleep(1200);
    assert.equal(settled,false,name);
    await other.goto('https://shopify.com/111/account/orders?signed-in');
    await saving;
    assert.ok(fs.existsSync(path.join(root,name,'session.json')));
  }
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
  const orderLink=new Function(fs.readFileSync(path.join(__dirname,'../src/links.js'),'utf8')+';return orderLink')();
  const state=path.join(profile,'session.json');
  assert.equal(fs.statSync(state).mode&0o777,0o600);
  await session(options,adapter);
  const saved=fs.readFileSync(state);
  // Orders arrive one at a time and complete, and saved ones are skipped.
  const written=[];
  const write=t.mock.method(process.stdout,'write',text=>{ written.push(text); return true; });
  try {
    await session({...options,since:'2026-01-01',saved:[['old',['old#1']]]},async ({progress,emit})=>{
      assert.equal(progress.begin('old','2026-03-01'),false);
      assert.equal(progress.begin('new','2026-02-01'),true);
      await emit({reference:'new#1',purchased:'2026-02-01'},start+'?orderID=1&token=x');
      await emit({reference:'new#2',purchased:'2025-12-31'});
      await assert.rejects(emit({reference:'old#1',purchased:'2026-02-01'}),/repeated/);
      progress.end();
    },orderLink);
  } finally { write.mock.restore(); }
  const events=written.filter(text=>text.startsWith('{"type"')).map(text=>JSON.parse(text));
  assert.deepEqual(events.map(event=>[event.type,event.done]),[['resumed',undefined],['status',1],['order',undefined],['status',2]]);
  assert.equal(events[0].key,'old');
  assert.deepEqual(events[2],{type:'order',key:'new',date:'2026-02-01',lines:[{reference:'new#1',purchased:'2026-02-01',order_url:start+'?orderID=1'}]});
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

  // A sign-in page that forwards elsewhere is an expired login, not an unknown layout.
  reply=undefined;
  signedIn=true;
  const adapterError=async ({visit,progress})=>{ progress.begin('order-1','2026-01-01'); await visit(start); throw Error('item "Tea" has no price\n  secret call log'); };
  await assert.rejects(session(options,adapterError),error=>{
    assert.equal(error.message,'Order parsing failed');
    assert.equal(error.cause,`item "Tea" has no price (order order-1, ${host}/your-orders/orders)`);
    return true;
  });
});

test('failures report their cause without query strings', t => {
  const { failSession } = require('../src/browser.cjs');
  const written=[];
  t.mock.method(process.stdout,'write',text=>{ written.push(text); return true; });
  const before=process.exitCode;
  t.after(()=>{ process.exitCode=before; });
  failSession(Error('page.goto: net::ERR_FAILED at https://shop.example/a?token=private#x\nCall log: private'));
  failSession(Error('Store authentication required',{cause:'shop.example/login'}));
  t.mock.restoreAll();
  assert.deepEqual(written.filter(text=>/"failure"/.test(text)).map(text=>JSON.parse(text).detail),
    ['page.goto: net::ERR_FAILED at https://shop.example/a','shop.example/login']);
  assert.equal(process.exitCode,10);
  process.exitCode=before;
});
