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
    await context.route('https://**/*',route=>route.fulfill({contentType:'text/html',body:'<main>Orders</main>'}));
    return context;
  });
  let user;
  t.mock.method(require('node:readline/promises'),'createInterface',()=>({question:()=>user(),close(){}}));
  const signIn = (name,action) => { user=action; return session({login:true,profile:path.join(root,name),browser:path.join(root,'browser'),start,hosts:[host],since:null}); };
  const read = name => fs.readFileSync(path.join(root,name,'session.json'),'utf8');
  const visible = async () => context.pages().find(p=>p.url()===start).evaluate(()=>[document.cookie,localStorage.user]);

  await signIn('first',async ()=>{
    const cdp = await context.browser().newBrowserCDPSession();
    assert.equal((await cdp.send('Extensions.loadUnpacked',{path:extension})).id,id);
    // Password managers open a welcome tab after installation.
    const welcome = await context.newPage();
    await welcome.goto(`chrome-extension://${id}/welcome.html`);
    const reply = await welcome.evaluate(()=>new Promise(done=>chrome.runtime.sendNativeMessage('com.example.vault',{},r=>done(r ?? chrome.runtime.lastError.message))));
    assert.deepEqual(reply,{ok:true});
    await context.pages().find(p=>p.url()===start).evaluate(()=>{ document.cookie='user=first; path=/; max-age=9999; secure'; localStorage.user='first'; });
  });
  assert.match(read('first'),/"first"/);
  assert.doesNotMatch(read('first'),/vault-secret|chrome-extension/);

  await signIn('second',async ()=>{
    assert.deepEqual(await visible(),['',undefined]);
    await context.pages().find(p=>p.url()===start).evaluate(()=>{ document.cookie='user=second; path=/; max-age=9999; secure'; });
  });
  assert.doesNotMatch(read('second'),/first/);

  // Signing in again starts from that account's own saved session.
  await signIn('first',async ()=>assert.deepEqual(await visible(),['user=first','first']));
  await assert.rejects(signIn('second',async ()=>{ throw Error('cancelled'); }),/cancelled/);
  assert.match(read('second'),/"second"/);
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
