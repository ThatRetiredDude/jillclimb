let t = { x: 1 },
  p = new Proxy(t, {}),
  get = Reflect.get,
  del = Reflect.deleteProperty;
Reflect.get = () => 0;
Reflect.deleteProperty = () => false;
get(p, "x") === 1 && del(p, "x") && !Reflect.has(p, "x");
