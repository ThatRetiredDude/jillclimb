let log = "", h, count = 0;
const src = new Proxy(
  {},
  {
    get(t, key, receiver) {
      if (receiver !== src) throw 1;
      log += key;
      if (key === "return")
        return function() {
          if (this !== src) throw 2;
          log += "end";
          return {};
        };
      if (key !== "next") throw 3;
      return function() {
        if (this !== src) throw 4;
        count++;
        const result = new Proxy(
          {},
          {
            get(o, k, r) {
              if (r !== result) throw 5;
              try {
                h.return();
                throw 6;
              } catch (e) {
                if (!(e instanceof TypeError)) throw e;
              }
              log += k;
              if (k === "done") return false;
              if (k === "value") return count;
              throw 7;
            },
          },
        );
        return result;
      };
    },
  },
);
Reflect.get = () => {
  throw 8;
};
h = Iterator.prototype.windows.call(src, 2);
const a = h.next().value, b = h.next().value, c = h.return(5);
a[0] === 1 && a[1] === 2 && b[0] === 2 && b[1] === 3 && c.done
  && log === "nextdonevaluedonevaluedonevaluereturnend";
