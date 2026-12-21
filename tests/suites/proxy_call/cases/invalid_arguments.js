// ProxyCreate rejects primitives without reflecting their contents.
for (const create of [(t, h) => new Proxy(t, h), Proxy.revocable]) {
  for (const target of [false, true]) {
    let message;
    for (const value of [17, 23, "text", 42n, Symbol("key"), null]) {
      try {
        if (target) create(value, {});
        else create({}, value);
        throw 1;
      } catch (error) {
        if (!(error instanceof TypeError)) throw error;
        if (message !== undefined && message !== error.message) throw 2;
        message = error.message;
      }
    }
  }
}
new Proxy({ x: true }, {}).x;
