const s = Symbol(), sentinel = {}, log = [];
const original = { skip: 0, first: 1, gone: 2, [s]: 3 };
const label = k => k === s ? "s" : k;
const proxy = new Proxy(original, {
  ownKeys() {
    log.push("keys");
    return ["skip", "first", "gone", s];
  },
  getOwnPropertyDescriptor(o, k) {
    log.push("d:" + label(k));
    const nested = {
      ...{
        get name() {
          return k;
        },
      },
    };
    return Object.getOwnPropertyDescriptor(o, nested.name);
  },
  get(o, k) {
    log.push("g:" + label(k));
    if (k === "first") delete o.gone;
    return o[k];
  },
});
const { skip, ...rest } = proxy;
const target = new Proxy(
  {},
  {
    set(o, k, v, receiver) {
      if (receiver !== target) throw 0;
      log.push("w:" + label(k));
      if (k === s) throw sentinel;
      o[k] = v;
      return true;
    },
  },
);
let caught = false;
try {
  Object.assign(target, rest);
} catch (e) {
  caught = e === sentinel;
}
const later = { ...target };
skip === 0 && !("skip" in rest) && !("gone" in rest) && rest[s] === 3
  && caught && later.first === 1 && !(s in later)
  && log.join() === "g:skip,keys,d:first,g:first,d:gone,d:s,g:s,w:first,w:s";
