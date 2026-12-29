// Runs a store adapter inside an imported ego lite profile. Cookies and site storage stay in that profile;
// only validated order lines leave the browser, framed by a per-run nonce on the runtime's output.

// The id a profiles() entry is selected by; the same id is printed to the user and matched for a sync.
function nativeProfileId(entry) {
  const id = entry && typeof entry === 'object' ? entry.id ?? entry.profileId : entry;
  return typeof id === 'string' || typeof id === 'number' ? String(id) : null;
}

async function nativeProfiles(ego, nonce) {
  const choices = [];
  for (const entry of await ego.profiles()) {
    const id = nativeProfileId(entry);
    if (id === null) continue;
    const name = entry && typeof entry === 'object' ? entry.name ?? entry.displayName ?? entry.title : null;
    choices.push({id, name: typeof name === 'string' ? name : null});
  }
  ego.write(`${nonce} profiles ${JSON.stringify(choices)}`);
}

function nativeAllowed(url, hosts) {
  let u;
  try { u = new URL(url); } catch { return false; }
  return u.protocol === 'https:' && !u.username && !u.password && !u.port && hosts.includes(u.hostname);
}

// Resolves a locator description to elements. Runs in the store page, so it must stay self-contained.
function nativeResolve({spec, mark, attribute}) {
  const clean = s => (s || '').replace(/\s+/g, ' ').trim();
  const test = (pattern, text) => pattern.regex
    ? new RegExp(pattern.regex, pattern.flags).test(text)
    : clean(text).toLowerCase().includes(clean(pattern.text).toLowerCase());
  const visible = el => {
    const box = el.getBoundingClientRect();
    return box.width > 0 && box.height > 0 && getComputedStyle(el).visibility !== 'hidden';
  };
  const IMPLICIT = {
    button: 'button, input[type=button], input[type=submit], input[type=reset], input[type=image], summary',
    link: 'a[href], area[href]',
    checkbox: 'input[type=checkbox]',
    heading: 'h1, h2, h3, h4, h5, h6',
  };
  const label = el => {
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const text = by.split(/\s+/).map(id => document.getElementById(id)?.textContent || '').join(' ');
      if (clean(text)) return clean(text);
    }
    if (clean(el.getAttribute('aria-label'))) return clean(el.getAttribute('aria-label'));
    if (el instanceof HTMLInputElement) return clean(el.value || el.alt || el.title);
    return clean(el.textContent) || clean(el.title);
  };
  const byRole = ({role, name}) => {
    const implicit = IMPLICIT[role] ? [...document.querySelectorAll(IMPLICIT[role])] : [];
    const found = [...document.querySelectorAll(`[role="${role}"]`)]
      .concat(implicit.filter(el => !el.hasAttribute('role') || el.getAttribute('role') === role));
    return found.filter(el => !el.closest('[aria-hidden=true]') && el.checkVisibility({visibilityProperty: true}))
      .filter(el => !name || test(name, label(el)));
  };
  const order = els => [...new Set(els)].sort((a, b) => a === b ? 0
    : a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
  const find = spec => {
    let els = spec.or ? order(spec.or.flatMap(find))
      : spec.role ? order(byRole(spec))
      : [...document.querySelectorAll(spec.css)];
    for (const filter of spec.filters) {
      if (filter.hasText) els = els.filter(el => test(filter.hasText, el.textContent));
      if (filter.visible !== undefined) els = els.filter(el => visible(el) === filter.visible);
    }
    if (spec.index === null) return els;
    const one = els.at(spec.index);
    return one ? [one] : [];
  };
  const els = find(spec);
  const enabled = el => !el.matches(':disabled') && !el.closest('[aria-disabled=true]');
  const first = els[0];
  if (mark && els.length === 1) first.setAttribute(attribute, mark);
  return {
    count: els.length,
    visible: !!first && visible(first),
    enabled: !!first && enabled(first),
    attributes: first ? Object.fromEntries([...first.attributes].map(a => [a.name, a.value])) : null,
  };
}

function nativeLocators(ego, token, refresh, evaluate) {
  const ATTRIBUTE = 'data-purchases-target';
  const timeoutError = what => Object.assign(Error(`Timed out waiting for ${what}`), {name: 'TimeoutError'});
  const pattern = value => value instanceof RegExp ? {regex: value.source, flags: value.flags}
    : typeof value === 'string' ? {text: value}
    : (() => { throw Error('Unsupported text matcher'); })();
  const query = (spec, mark = null) => evaluate(nativeResolve, {spec, mark, attribute: ATTRIBUTE});
  // Strict like Playwright: actions need exactly one element and wait for it to appear.
  const single = async (spec, timeout, ready, mark) => {
    const deadline = Date.now() + timeout;
    for (;;) {
      const result = await query(spec, mark);
      if (result.count > 1) throw Error('Locator matched more than one element');
      if (result.count === 1 && ready(result)) return result;
      if (Date.now() >= deadline) throw timeoutError('locator');
      await new Promise(resolve => setTimeout(resolve, 100));
    }
  };
  let marks = 0;
  const locator = spec => ({
    first: () => locator({...spec, index: 0}),
    last: () => locator({...spec, index: -1}),
    nth: index => locator({...spec, index}),
    or: other => locator({or: [spec, other.spec], filters: [], index: null}),
    filter: ({hasText, visible} = {}) => locator({...spec, filters: [...spec.filters,
      ...hasText === undefined ? [] : [{hasText: pattern(hasText)}],
      ...visible === undefined ? [] : [{visible: !!visible}]]}),
    count: async () => (await query(spec)).count,
    isVisible: async () => {
      const result = await query(spec);
      if (result.count > 1) throw Error('Locator matched more than one element');
      return result.visible;
    },
    isEnabled: async ({timeout = 30000} = {}) => (await single(spec, timeout, () => true)).enabled,
    getAttribute: async (name, {timeout = 30000} = {}) => (await single(spec, timeout, () => true)).attributes[name] ?? null,
    click: async ({timeout = 30000} = {}) => {
      const mark = `${token}-${++marks}`;
      await single(spec, timeout, result => result.visible && result.enabled, mark);
      await ego.click(`loc=css:[${ATTRIBUTE}="${mark}"]`, {timeout: Math.min(timeout, 10000), label: 'Load more orders'});
      await refresh();
    },
    spec,
  });
  const css = selector => {
    if (typeof selector !== 'string') throw Error('Unsupported selector');
    // Playwright's :visible pseudo-class is supported as a suffix of the whole selector.
    const visible = /:visible$/.test(selector);
    const plain = selector.replace(/:visible$/, '');
    if (plain.includes(':visible')) throw Error('Unsupported selector');
    return locator({css: plain, filters: visible ? [{visible: true}] : [], index: null});
  };
  const role = (name, options = {}) => {
    if (!/^[a-z]+$/.test(name)) throw Error('Unsupported role');
    return locator({role: name, name: options.name === undefined ? null : pattern(options.name), filters: [], index: null});
  };
  return {css, role, timeoutError};
}

// Playwright-style network events for adapters that read the store's own API responses.
function nativeNetwork(ego, hosts) {
  const EVENTS = {
    'Network.requestWillBeSent': 'request',
    'Network.responseReceived': 'response',
    'Network.loadingFinished': 'requestfinished',
    'Network.loadingFailed': 'requestfailed',
  };
  const listeners = new Map(Object.values(EVENTS).map(name => [name, new Set()]));
  let enabled = false, timer = null, pumping = Promise.resolve(), failure = null;
  const finished = new Set(), failed = new Set();
  const response = ({requestId, response: r}) => {
    const headers = Object.fromEntries(Object.entries(r.headers || {}).map(([k, v]) => [k.toLowerCase(), String(v)])
      .filter(([k]) => k !== 'set-cookie'));
    const body = async () => {
      // Only the store's own responses may be read, never third-party ones.
      if (!nativeAllowed(r.url, hosts)) throw Error('Response outside the permitted store domains');
      // Bodies are read only once loading has finished, never mid-stream.
      for (const deadline = Date.now() + 15000; !finished.has(requestId);) {
        if (failed.has(requestId) || Date.now() >= deadline) throw Error('Response did not complete');
        await new Promise(resolve => setTimeout(resolve, 100));
        await pump();
      }
      const {body, base64Encoded} = await ego.cdp('Network.getResponseBody', {requestId});
      return base64Encoded ? Buffer.from(body, 'base64').toString('utf8') : body;
    };
    return {url: () => r.url, status: () => r.status, ok: () => r.status >= 200 && r.status < 300,
      headers: () => headers, text: body, json: async () => JSON.parse(await body())};
  };
  const dispatch = event => {
    const name = EVENTS[event.method];
    if (!name || !event.params) return;
    if (name === 'requestfinished') finished.add(event.params.requestId);
    if (name === 'requestfailed') failed.add(event.params.requestId);
    const subject = name === 'response' ? response(event.params) : {url: () => event.params.request?.url ?? null};
    for (const listener of listeners.get(name)) listener(subject);
  };
  // Network.enable and discarding stale events finish before the page is used again.
  let ready = Promise.resolve();
  const pump = () => {
    pumping = pumping.then(async () => {
      if (!enabled) return;
      try { for (const event of await ego.events()) dispatch(event); }
      catch (error) { failure ??= error; }
    });
    return pumping;
  };
  const active = () => [...listeners.values()].some(set => set.size);
  return {
    on(name, listener) {
      if (!listeners.has(name)) throw Error(`Unsupported page event ${name}`);
      if (!enabled) {
        enabled = true;
        ready = pumping = ego.cdp('Network.enable').then(() => ego.events()).then(() => {}, error => { failure ??= error; });
      }
      listeners.get(name).add(listener);
      timer ??= setInterval(pump, 200);
    },
    async ready() {
      await ready;
      if (failure) throw failure;
    },
    off(name, listener) {
      listeners.get(name)?.delete(listener);
      if (!active()) { clearInterval(timer); timer = null; }
    },
    async drain() {
      if (enabled && active()) await pump();
      if (failure) throw failure;
    },
    stop() {
      clearInterval(timer);
      timer = null;
      enabled = false;
    },
  };
}

// The subset of Playwright's Page the bundled adapters use, implemented with the ego lite Page API.
function nativePage(ego, hosts, token) {
  let current = 'about:blank';
  const refresh = async () => { current = await ego.url(); };
  const locators = nativeLocators(ego, token, refresh, (fn, arg) => evaluate(fn, arg));
  const network = nativeNetwork(ego, hosts);
  const evaluate = async (fn, arg) => {
    await network.ready();
    // ego lite rejects an explicit undefined argument.
    const value = typeof fn !== 'function' ? await ego.evaluate(String(fn))
      : arg === undefined ? await ego.evaluate(fn) : await ego.evaluate(fn, arg);
    await refresh();
    return value;
  };
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const waitForFunction = async (fn, arg, {timeout = 30000, polling = 100} = {}) => {
    const deadline = timeout ? Date.now() + timeout : Infinity;
    for (;;) {
      if (await evaluate(fn, arg)) return true;
      if (Date.now() >= deadline) throw locators.timeoutError('page function');
      await sleep(typeof polling === 'number' ? polling : 100);
    }
  };
  const page = {
    url: () => current,
    evaluate,
    $$eval: (selector, fn, arg) => evaluate(`(${fn})(Array.from(document.querySelectorAll(${JSON.stringify(String(selector))}))${arg === undefined ? '' : `, ${JSON.stringify(arg)}`})`),
    waitForFunction,
    waitForSelector: async (selector, {timeout = 30000, state = 'visible'} = {}) => {
      const target = locators.css(selector);
      const deadline = Date.now() + timeout;
      const shown = state === 'visible' || state === 'hidden' ? target.filter({visible: true}) : target;
      const present = state === 'visible' || state === 'attached';
      for (;;) {
        if (!!await shown.count() === present) return null;
        if (Date.now() >= deadline) throw locators.timeoutError(`selector ${selector}`);
        await sleep(100);
      }
    },
    waitForLoadState: async (state = 'load', {timeout = 30000} = {}) => {
      await ego.waitForLoadState(state, {timeout});
      await refresh();
    },
    waitForTimeout: async ms => {
      await sleep(ms);
      await network.drain();
      await refresh();
    },
    locator: selector => locators.css(selector),
    getByRole: (role, options) => locators.role(role, options),
    on: (name, listener) => { network.on(name, listener); return page; },
    off: (name, listener) => { network.off(name, listener); return page; },
    // Only AliExpress's display currency preference leaves the page; no other cookie is read out.
    context: () => ({
      cookies: async () => {
        if (!nativeAllowed(current, hosts)) return [];
        const currency = await ego.evaluate(() => {
          const pair = document.cookie.split(/;\s*/).find(p => p.startsWith('aep_usuc_f='));
          let value = '';
          try { value = decodeURIComponent(pair ? pair.slice(11) : ''); } catch {}
          return /(?:^|&)c_tp=([A-Z]{3})(?:&|$)/.exec(value)?.[1] ?? null;
        });
        return currency ? [{name: 'aep_usuc_f', value: `c_tp=${currency}`, domain: new URL(current).hostname, path: '/'}] : [];
      },
    }),
  };
  return {page, refresh, network};
}

async function nativeSession(ego, config, adapter) {
  const {nonce, profileId, start, hosts, since} = config;
  const LOGIN = /\/(?:ap\/signin|login|signin|captcha|challenge)(?:[/?#]|$)/i;
  let task = null, bridge = null;
  try {
    let id;
    try {
      const entry = (await ego.profiles()).find(p => nativeProfileId(p) === profileId);
      id = entry && (typeof entry === 'object' ? entry.id ?? entry.profileId : entry);
      if (id !== undefined && id !== null) task = await ego.createTaskSpace(`purchases ${adapter.name} ${nonce.slice(0, 8)}`, {profileId: id});
    } catch {}
    if (!task) throw Error('Ego profile unavailable');
    const egoPage = task.page('p1');
    bridge = nativePage(egoPage, hosts, nonce);
    const {page, refresh} = bridge;
    const visit = async url => {
      const next = new URL(url, start).href;
      if (!nativeAllowed(next, hosts)) throw Error('Unexpected order page domain');
      await bridge.network.ready();
      await egoPage.goto(next, {waitUntil: 'domcontentloaded', timeout: 45000});
      await refresh();
      if (!nativeAllowed(page.url(), hosts)) throw Error('Unexpected order page domain');
      const state = await egoPage.evaluate(() => {
        const shown = el => {
          const box = el.getBoundingClientRect();
          return box.width > 0 && box.height > 0 && getComputedStyle(el).visibility !== 'hidden';
        };
        return {
          status: performance.getEntriesByType('navigation').at(-1)?.responseStatus ?? 0,
          challenge: [...document.querySelectorAll('input[type=password], #captchacharacters')].some(shown),
        };
      });
      if (state.status < 200 || state.status > 299 || LOGIN.test(page.url()) || state.challenge) throw Error('Store authentication required');
    };
    await visit(start);
    const seen = new Set();
    const emit = async (line, url) => {
      if (!line || typeof line !== 'object' || Array.isArray(line)) throw Error('Missing or repeated order line');
      const record = {...line};
      delete record.order_url;
      if (url) record.order_url = orderLink(url, hosts);
      if (!record.reference || seen.has(record.reference)) throw Error('Missing or repeated order line');
      seen.add(record.reference);
      if (!since || record.purchased >= since) ego.write(`${nonce} line ${JSON.stringify(record)}`);
    };
    try { await adapter({page, start, visit, emit, since}); }
    catch (error) {
      if (['Unexpected order page domain', 'Store authentication required'].includes(error.message)) throw error;
      throw Error('Order parsing failed');
    }
    await bridge.network.drain().catch(() => {});
    ego.write(`${nonce} done`);
  } catch (error) {
    // Errors from the browser or adapters may contain receipts, URLs or credentials; report only a code.
    const code = ({
      'Store authentication required': 10,
      'Order parsing failed': 12,
      'Unexpected order page domain': 13,
      'Ego profile unavailable': 14,
    })[error?.message] ?? 1;
    ego.write(`${nonce} fail ${code}`);
  } finally {
    bridge?.network.stop();
    if (task) await task.finish({keep: []}).catch(() => {});
  }
}
