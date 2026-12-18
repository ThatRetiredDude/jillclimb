for (const cycle of ["handler", "target", "indirect"]) {
  const target = {}, handler = {}, proxy = new Proxy(target, handler);
  const link = cycle === "handler" ? handler : target;
  Object.setPrototypeOf(
    link,
    cycle === "indirect" ? Object.create(proxy) : proxy,
  );
  throws(RangeError, () => proxy.key);
  throws(RangeError, () => "key" in proxy);
  throws(RangeError, () => proxy.key = 3);
  Object.setPrototypeOf(link, null);
  proxy.key = 4;
  check(target.key === 4);
}
true;
