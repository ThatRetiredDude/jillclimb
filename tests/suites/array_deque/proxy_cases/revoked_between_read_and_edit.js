let reads = 0, rejected = 0;
const t = {
  length: 1,
  get 0() {
    ++reads;
    p.revoke();
    return 8;
  },
};
const p = Proxy.revocable(t, {});
try {
  Array.prototype.pop.call(p.proxy);
} catch (e) {
  if (e instanceof TypeError) ++rejected;
}
const parent = Proxy.revocable(
  {},
  {
    set() {
      throw 1;
    },
  },
);
const x = {
  get length() {
    ++reads;
    parent.revoke();
    return 1;
  },
};
Object.setPrototypeOf(x, parent.proxy);
try {
  Array.prototype.push.call(x, 9);
} catch (e) {
  if (e instanceof TypeError) ++rejected;
}
rejected === 2 && reads === 2 && Object.hasOwn(t, 0)
  && t.length === 1 && !Object.hasOwn(x, 1);
