'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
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
};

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

async function session(options, adapter, orderLink) {
  const {login, profile, start, hosts, since, cookies: copied} = options;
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
      await page.goto(start,{waitUntil:'domcontentloaded'});
      const terminal = require('node:readline/promises').createInterface({input:process.stdin,output:process.stderr});
      try { await terminal.question('Extensions you install in this window, such as a password manager, are kept for later sign-ins.\nSign in, open order history, then press Enter here to save the session: '); }
      finally { terminal.close(); }
    }
    const visit = async url => {
      const next = new URL(url, start).href;
      if (!allowed(next,hosts)) throw Error('Unexpected order page domain');
      const response = await page.goto(next, {waitUntil:'domcontentloaded',timeout:45000});
      if (/\/(?:captcha|challenge)(?:[/?#]|$)/i.test(page.url()) || await page.locator('#captchacharacters:visible').count()) throw Error('Store asked for human verification');
      if (!allowed(page.url(), hosts) || /\/(?:ap\/signin|login|signin)(?:[/?#]|$)/i.test(page.url()) || await page.locator('input[type=password]:visible').count()) throw Error('Store authentication required');
      if (!response?.ok()) throw Error('Store returned an error page');
    };
    await visit(start);
    const seen = new Set();
    const emit = async (line, url) => {
      if (url) line.order_url = orderLink(url, hosts);
      if (!line.reference || seen.has(line.reference)) throw Error('Missing or repeated order line');
      seen.add(line.reference);
      if (!since || line.purchased >= since) process.stdout.write(JSON.stringify(line)+'\n');
    };
    if (!login) {
      try { await adapter({page,start,visit,emit,since}); }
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

module.exports = { cookies, allowed, session };
