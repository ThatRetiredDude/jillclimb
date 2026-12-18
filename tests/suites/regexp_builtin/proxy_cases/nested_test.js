const test = RegExp.prototype.test;
let depth = 0;
const p = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== p || k !== "exec") throw 1;
      if (++depth < 32 && !test.call(p, 1)) throw 2;
      return function(s) {
        return this === p && s === "1" ? {} : null;
      };
    },
  },
);
let ok = false;
try {
  ok = test.call(p, 1);
} catch (e) {}
ok && depth === 32;
