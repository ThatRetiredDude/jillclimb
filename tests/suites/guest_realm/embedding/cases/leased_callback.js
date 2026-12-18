const lend = ((service) => {
  delete globalThis.service;
  return async function(take) {
    const { proxy, revoke } = Proxy.revocable(service, {});
    using lease = { [Symbol.dispose]: revoke };
    take(proxy);
    await using turn = null;
  };
})(service);

let held;
((depth) => {
  let call = lend;
  for (let i = 0; i < depth; ++i) {
    const next = call;
    call = (take) => {
      const pending = next(take);
      return pending;
    };
  }
  const result = call((proxy) => {
    held = proxy;
  });
  return result;
});
