let n = 0, reads = 0;
const pair = Proxy.revocable(
  {},
  {
    get(t, k) {
      if (k !== "next") throw 1;
      reads++;
      return function() {
        if (this !== pair.proxy) throw 2;
        return { value: ++n };
      };
    },
  },
);
const c = Iterator.concat({
  [Symbol.iterator]() {
    return pair.proxy;
  },
});
const h = Iterator.zipKeyed({ item: c }), alias = h;
const first = h.next();
pair.revoke();
reads === 1 && first.value.item === 1;
