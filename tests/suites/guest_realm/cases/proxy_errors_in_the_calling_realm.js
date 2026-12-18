let g = child().global;
function operations(realm) {
  const R = realm.Reflect;
  const cases = [
    ["apply", [null, []]],
    ["construct", [[]]],
    ["get", ["name"]],
    ["set", ["x", 17]],
    ["has", ["x"]],
    ["deleteProperty", ["x"]],
    ["defineProperty", ["x", { value: 17 }]],
    ["getOwnPropertyDescriptor", ["name"]],
    ["getPrototypeOf", []],
    ["setPrototypeOf", [null]],
    ["isExtensible", []],
    ["preventExtensions", []],
    ["ownKeys", []],
  ];
  for (const [key, args] of cases) {
    let hits = 0, handler = {};
    Object.defineProperty(handler, key, {
      get() {
        hits++;
        if (hits === 1) return R[key];
        if (hits === 2) throw g;
        return true;
      },
    });
    const pair = g.Proxy.revocable(function() {}, handler);
    const invoke = () => R[key](pair.proxy, ...args);
    const caught = () => {
      try {
        invoke();
      } catch (e) {
        return e;
      }
    };
    invoke();
    if (caught() !== g || !(caught() instanceof realm.TypeError)) return false;
    pair.revoke();
    if (!(caught() instanceof realm.TypeError) || hits !== 3) return false;
  }
  return true;
}
g.TypeError !== TypeError && operations(globalThis) && operations(g);
