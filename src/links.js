// Keep navigation identifiers, never signed query parameters, tracking or fragments.
function orderLink(raw, hosts) {
  if (!raw) return undefined;
  const url = new URL(raw);
  if (url.protocol !== 'https:' || url.username || url.password || url.port || !hosts.includes(url.hostname)) {
    throw Error('Unexpected order page domain');
  }
  url.hash = '';
  for (const key of [...url.searchParams.keys()]) {
    if (!/^(orderid|order_number|shop_id|act|oid|catalog|list-catalog)$/i.test(key)) url.searchParams.delete(key);
  }
  return url.href;
}
