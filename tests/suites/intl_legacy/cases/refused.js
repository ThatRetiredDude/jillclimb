function check(C) {
  var base = Object.create(C.prototype), mode = 0, trace = "", n = 0;
  var x = new Proxy(base, {
    getPrototypeOf(t) {
      trace += "p";
      return C.prototype;
    },
    defineProperty(t, k, d) {
      trace += "d";
      if (mode === 1) throw 8;
      return mode === 2;
    },
  });
  try {
    C.call(x, "en", {
      get localeMatcher() {
        throw 7;
      },
    });
  } catch (e) {
    if (e === 7 && trace === "") n++;
  }
  try {
    C.call(x);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
  mode = 1;
  try {
    C.call(x);
  } catch (e) {
    if (e === 8) n++;
  }
  mode = 2;
  try {
    C.call(x);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
  return n === 4 && trace === "pdpdpd"
    && !Object.getOwnPropertySymbols(base).length;
}
check(Intl.DateTimeFormat) && check(Intl.NumberFormat);
