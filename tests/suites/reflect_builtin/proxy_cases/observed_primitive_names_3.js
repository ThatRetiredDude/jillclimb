let t = {}, a = new Proxy(t, {});
Reflect.defineProperty(a, 893456, { value: 1, configurable: true })
  && Reflect.has(a, 893456) && Reflect.deleteProperty(a, 893456)
  && !Reflect.has(t, 893456);
