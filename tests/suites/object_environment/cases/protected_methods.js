let log = "",
  mask = new Proxy(
    {},
    {
      get(t, k) {
        log += "b";
        return false;
      },
    },
  ),
  o = new Proxy(
    {},
    {
      has(t, k) {
        if (k !== "x") return false;
        log += "h";
        return true;
      },
      get(t, k, r) {
        if (r !== o) throw 1;
        if (k === Symbol.unscopables) {
          log += "u";
          return mask;
        }
        log += "g";
        return 1;
      },
      set(t, k, v, r) {
        log += "s";
        return r === o && v === 3;
      },
      deleteProperty(t, k) {
        log += "d";
        return false;
      },
    },
  );
Reflect.get =
  Reflect.has =
  Reflect.set =
  Reflect.deleteProperty =
    () => {
      throw 2;
    };
let ok;
with (o) {
  x += 2;
  ok = !delete x;
}
log === "hubhghshubd" && ok;
