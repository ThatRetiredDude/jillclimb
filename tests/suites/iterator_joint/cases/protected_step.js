let log = "";
const result = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== result) throw 1;
      log += k;
      return k === "value" ? 17 : false;
    },
  },
);
const it = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== it) throw 2;
      if (k === Symbol.iterator) {
        log += "i";
        return () => it;
      }
      log += k;
      if (k === "next")
        return function() {
          if (this !== it) throw 3;
          return result;
        };
      if (k === "return") throw 4;
    },
  },
);
const h = Iterator.zip([[], it], { mode: "strict" });
let typed = false;
try {
  h.next();
} catch (e) {
  typed = e instanceof TypeError;
}
const c = Iterator.concat(it);
typed && c.next().value === 17 && log === "inextdonereturninextdonevalue"
  && h.next().done;
