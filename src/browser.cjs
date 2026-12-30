'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: sleep } = require('node:timers/promises');
const { chromium } = require('playwright-core');

// Parse cookies copied by `--from` or exported by the user, keeping those the store would receive.
function cookies(text, hosts) {
  function parse(input) {
    try { return JSON.parse(input); }
    catch { throw Error('Cookie file is not valid JSON'); }
  }
  const raw = /^\s*[\[{]/.test(text) ? parse(text) : text.split(/\r?\n/)
    .filter(line => line.trim() && (!line.startsWith('#') || line.startsWith('#HttpOnly_')))
    .map(line => {
      const [domain, subdomains, path, secure, expires, name, value] = line.replace(/^#HttpOnly_/, '').split('\t');
      return {domain: subdomains === 'TRUE' ? '.' + domain.replace(/^\./, '') : domain,
        path, secure: secure === 'TRUE', expires: Number(expires), name, value, httpOnly: line.startsWith('#HttpOnly_')};
    });
  const result = [];
  for (const c of Array.isArray(raw) ? raw : raw.cookies) {
    const domain = c.domain.toLowerCase();
    if (!hosts.some(host => domain.startsWith('.') ? ('.' + host).endsWith(domain) : host === domain)) continue;
    const expiry = c.expirationDate ?? c.expires ?? -1;
    if (expiry > 0 && expiry <= Date.now()/1000) continue;
    if (!c.name || typeof c.value !== 'string') throw Error('Invalid cookie');
    const sameSite = ({strict:'Strict', lax:'Lax', none:'None', no_restriction:'None'})[c.sameSite?.toLowerCase()];
    result.push({domain, path: c.path || '/', name:c.name, value:c.value,
      secure:true, httpOnly:!!c.httpOnly, expires:expiry > 0 ? expiry : -1, sameSite});
  }
  if (!result.length) throw Error('No matching cookies');
  return result;
}

function allowed(url, hosts) {
  const u = new URL(url);
  return u.protocol === 'https:' && !u.username && !u.password && !u.port && hosts.includes(u.hostname);
}

// Messages that carry no page content, mapped to the exit codes src/browser.rs explains.
const FAILURES = {
  'Store authentication required':10,
  'Cannot import cookies for this store':11,
  'Order parsing failed':12,
  'Unexpected order page domain':13,
  'Store asked for human verification':14,
  'Store returned an error page':15,
  'Sign-in window closed':16,
};

const SIGN_IN = /\/(?:ap\/signin|login|signin)(?:\.html)?(?:[/?#]|$)/i;
const POLL = 250;

// Shopify hosts every shop's accounts on one domain, told apart by the ID in the path.
function hostedShop(url) {
  const u = new URL(url);
  return u.hostname === 'shopify.com' ? u.pathname.match(/^\/(?:authentication\/)?(\d+)(?:\/|$)/)?.[1] : undefined;
}

// Resolves once any tab of this store shows a fully loaded order history on two consecutive polls.
async function signedIn(context, page, start, hosts, marker) {
  // A shop registered by its own domain reveals its ID where its account page first redirects.
  let shop = hostedShop(start);
  page.on('framenavigated', frame => {
    if (frame === page.mainFrame() && URL.canParse(frame.url())) shop ??= hostedShop(frame.url());
  });
  // The user may navigate away or retry before this finishes loading.
  page.goto(start,{waitUntil:'commit'}).catch(() => {});
  const probe = `document.readyState === 'complete'
    && ![...document.querySelectorAll('input[type=password]')].some(e => e.getClientRects().length)
    && !!(${marker})()`;
  let previous = new Map();
  for (;;) {
    const tabs = context.pages();
    // Chrome keeps running on macOS after its last window closes.
    if (!tabs.length) throw Error('Sign-in window closed');
    const current = new Map();
    await Promise.all(tabs.map(async tab => {
      const url = tab.url();
      // Never run code in sign-in pages, extensions or other sites.
      if (!URL.canParse(url) || !allowed(url, hosts) || SIGN_IN.test(url)) return;
      if (new URL(url).hostname === 'shopify.com' && (!shop || hostedShop(url) !== shop)) return;
      // A tab that is navigating may not answer; it must not hold up the others.
      const ready = await Promise.race([tab.evaluate(probe).catch(() => false), sleep(1000, false)]);
      if (ready && tab.url() === url) current.set(tab, url);
    }));
    for (const [tab, url] of current) if (previous.get(tab) === url) return;
    previous = current;
    await sleep(POLL);
  }
}

const EMPTY = {cookies:[],origins:[]};

// One profile is shared by all stores so extensions stay installed. It holds a store's
// session only while its window is open: sessions themselves live in session.json.
async function signInBrowser(dir) {
  fs.mkdirSync(dir, {recursive:true,mode:0o700});
  // Desktop password managers register their helper only in Chrome's default directory.
  const chrome = process.platform === 'darwin' ? 'Library/Application Support/Google/Chrome' : '.config/google-chrome';
  const helpers = path.join(os.homedir(), chrome, 'NativeMessagingHosts');
  const link = path.join(dir, 'NativeMessagingHosts');
  if (fs.existsSync(helpers) && !fs.existsSync(link)) fs.symlinkSync(helpers, link);
  return chromium.launchPersistentContext(dir, {channel:'chrome',headless:false,chromiumSandbox:true,viewport:null,
    // Without background networking, extensions cannot download or update.
    ignoreDefaultArgs:['--disable-extensions','--disable-background-networking']});
}

// Tells the caller what has been read, one JSON object per line. An order is sent only once it is
// complete, so the caller can keep it and list it in `saved` when an interrupted sync continues.
function tracker(saved, write) {
  const known = new Map(saved);
  const state = {done:0,resumed:0,found:0,total:null,oldest:null,date:null};
  let order = null;
  const update = changes => {
    // `date` is how far back the sync has reached; lists may revisit newer orders.
    const {date, ...rest} = changes;
    Object.assign(state, rest);
    if (date && (!state.date || date < state.date)) state.date = date;
    write({type:'status',...state});
  };
  return {
    references: [...known.values()].flat(),
    // Reports a listing: orders `found` so far, the exact `total` once known, the `oldest` possible date.
    list: update,
    // Starts an order, or returns false when an earlier attempt already read it.
    begin(key, date) {
      if (known.has(key)) {
        update({done:state.done+1,resumed:state.resumed+1,date});
        return false;
      }
      order = {key,date:date ?? null,lines:[]};
      return true;
    },
    add(line) { order.lines.push(line); },
    end() {
      write({type:'order',...order});
      update({done:state.done+1,date:order.date});
      order = null;
    },
  };
}

async function session(options, adapter, orderLink) {
  const {login, profile, start, hosts, since, cookies: copied, saved: earlier = []} = options;
  const state = path.join(profile, 'session.json');
  fs.mkdirSync(profile, {recursive:true,mode:0o700});
  // Copied cookies are checked headlessly, the same way a later sync will use them.
  const interactive = login && !copied;
  const saved = !copied && fs.existsSync(state) ? state : undefined;
  const browser = interactive ? await signInBrowser(options.browser) : await chromium.launch({channel: 'chrome',headless:true,chromiumSandbox:true});
  try {
    const context = interactive ? browser : await browser.newContext({storageState: saved});
    if (interactive) await context.setStorageState(saved ?? EMPTY);
    if (copied) {
      try { await context.addCookies(cookies(copied, hosts)); }
      catch { throw Error('Cannot import cookies for this store'); }
    }
    const page = await context.newPage();
    if (interactive) {
      console.error('Sign in to the store in the Chrome window. The session is saved and the window closes as soon as your order history appears.\nInstall any extension you want, such as a password manager, before signing in; it is kept for later sign-ins. Close the window to cancel.');
      await signedIn(context, page, start, hosts, adapter.signedIn);
      console.error('Signed in. Saving the session...');
    }
    const visit = async url => {
      const next = new URL(url, start).href;
      if (!allowed(next,hosts)) throw Error('Unexpected order page domain');
      const response = await page.goto(next, {waitUntil:'domcontentloaded',timeout:45000});
      if (/\/(?:captcha|challenge)(?:[/?#]|$)/i.test(page.url()) || await page.locator('#captchacharacters:visible').count()) throw Error('Store asked for human verification');
      if (!allowed(page.url(), hosts) || SIGN_IN.test(page.url()) || await page.locator('input[type=password]:visible').count()) throw Error('Store authentication required');
      if (!response?.ok()) throw Error('Store returned an error page');
    };
    if (!interactive) await visit(start);
    const progress = tracker(earlier, event => process.stdout.write(JSON.stringify(event)+'\n'));
    const seen = new Set(progress.references);
    const emit = async (line, url) => {
      if (url) line.order_url = orderLink(url, hosts);
      if (!line.reference || seen.has(line.reference)) throw Error('Missing or repeated order line');
      seen.add(line.reference);
      if (!since || line.purchased >= since) progress.add(line);
    };
    if (!login) {
      try { await adapter({page,start,visit,emit,since,progress}); }
      catch (error) {
        if (Object.hasOwn(FAILURES, error.message)) throw error;
        throw Error('Order parsing failed');
      }
    }
    const snapshot = await context.storageState({indexedDB:true});
    if (!snapshot.cookies.length && !snapshot.origins.length) throw Error('Empty browser session');
    fs.writeFileSync(state+'.new',JSON.stringify(snapshot),{mode:0o600});
    fs.renameSync(state+'.new',state);
  } finally {
    // The user may already have closed the window; the next sign-in clears it again.
    if (interactive) await browser.setStorageState(EMPTY).catch(() => {});
    await browser.close();
  }
}

// Errors from Chromium or adapters may contain receipts, URLs or credentials.
function failSession(error) {
  process.exitCode = Object.hasOwn(FAILURES, error.message) ? FAILURES[error.message] : 1;
}

module.exports = { cookies, allowed, session, tracker };
