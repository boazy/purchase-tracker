'use strict';
const fs = require('node:fs');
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

async function session(options, adapter, orderLink) {
  const {login, profile, start, hosts, since, cookies: copied} = options;
  const state = path.join(profile, 'session.json');
  fs.mkdirSync(profile, {recursive:true,mode:0o700});
  // Copied cookies are checked headlessly, the same way a later sync will use them.
  const interactive = login && !copied;
  const browser = await chromium.launch({channel: 'chrome',headless:!interactive});
  try {
    const context = await browser.newContext({storageState: !copied && fs.existsSync(state) ? state : undefined});
    if (copied) {
      try { await context.addCookies(cookies(copied, hosts)); }
      catch { throw Error('Cannot import cookies for this store'); }
    }
    const page = await context.newPage();
    if (interactive) {
      await page.goto(start,{waitUntil:'domcontentloaded'});
      const terminal = require('node:readline/promises').createInterface({input:process.stdin,output:process.stderr});
      try { await terminal.question('Sign in, open order history, then press Enter here to save the session: '); }
      finally { terminal.close(); }
    }
    const visit = async url => {
      const next = new URL(url, start).href;
      if (!allowed(next,hosts)) throw Error('Unexpected order page domain');
      const response = await page.goto(next, {waitUntil:'domcontentloaded',timeout:45000});
      if (!response?.ok() || !allowed(page.url(), hosts) || /\/(?:ap\/signin|login|signin|captcha|challenge)(?:[/?#]|$)/i.test(page.url()) || await page.locator('input[type=password]:visible, #captchacharacters:visible').count()) throw Error('Store authentication required');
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
        if (['Unexpected order page domain','Store authentication required'].includes(error.message)) throw error;
        throw Error('Order parsing failed');
      }
    }
    const snapshot = await context.storageState({indexedDB:true});
    if (!snapshot.cookies.length && !snapshot.origins.length) throw Error('Empty browser session');
    fs.writeFileSync(state+'.new',JSON.stringify(snapshot),{mode:0o600});
    fs.renameSync(state+'.new',state);
  } finally { await browser.close(); }
}

// Errors from Chromium or adapters may contain receipts, URLs or credentials.
function failSession(error) {
  process.exitCode = ({
    'Store authentication required':10,
    'Cannot import cookies for this store':11,
    'Order parsing failed':12,
    'Unexpected order page domain':13,
  })[error.message] || 1;
}

module.exports = { cookies, allowed, session };
