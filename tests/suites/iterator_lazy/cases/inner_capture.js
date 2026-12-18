let reads = 0, n = 0;
const inner = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== inner) throw 1;
      if (k === Symbol.iterator) return undefined;
      if (k !== "next" || ++reads !== 1) throw 2;
      return function() {
        if (this !== inner) throw 3;
        return { value: ++n, done: n > 2 };
      };
    },
  },
);
Reflect.get = null;
const h = [0, 1].values().flatMap(i => i === 0 ? inner : [9]);
h.next().value === 1 && h.next().value === 2 && h.next().value === 9
  && h.return().done && reads === 1 && n === 3;
