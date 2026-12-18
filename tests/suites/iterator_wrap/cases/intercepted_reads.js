let order = "";
const proxy = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== src) throw 1;
      if (k === Symbol.iterator) {
        order += "i";
        return () => src;
      }
      if (k === "next") {
        order += "n";
        return function() {
          if (this !== src) throw 2;
          return new Proxy(
            {},
            {
              get(t, k) {
                order += k;
                return k.length > 4 ? 9 : false;
              },
            },
          );
        };
      }
      if (k === "return") {
        order += "r";
        return function() {
          if (this !== src) throw 3;
          return {};
        };
      }
      throw 4;
    },
  },
);
const src = Object.create(proxy);
Reflect.get = null;
const h = Iterator.from(src);
const seen = h.some(v => v === 9);
Iterator.prototype[Symbol.dispose].call(src);
seen && order === "indonevaluerr";
