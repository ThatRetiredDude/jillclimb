const obj = { n: 0 },
  sym = Symbol("key"),
  src = [9, obj, sym, 11n, obj, 2, 3, 4, 5, 6];
const w = src.values().windows(4, "allow-partial"), alias = w;
const h = src.values().chunks(4),
  idle = src.values().windows(12, "allow-partial");
const partial = [obj].values().chunks(3);
let n = 0;
const proxy = Proxy.revocable(
  {},
  {
    get() {
      return function() {
        if (this !== proxy.proxy) throw 1;
        return { value: ++n };
      };
    },
  },
);
const revoked = Iterator.prototype.windows.call(proxy.proxy, 3);
const first = w.next().value, second = w.next().value;
first[1] = 7;
second[1] = 17;
second[2] = 27;
second[3] = 37;
if (revoked.next().value[2] !== 3) throw 2;
proxy.revoke();
partial.next().value[0] === obj && h.next().value[1] === obj
  && second[0] === obj;
