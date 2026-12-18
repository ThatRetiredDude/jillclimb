let names = "",
  p = new Proxy(
    { length: 1 },
    {
      get(t, k) {
        if (k === "length") return 1;
        names += "g";
        return NaN;
      },
      has() {
        names += "h";
        return false;
      },
    },
  ),
  a = Array.prototype;
a.indexOf.call(p, undefined) === -1 && a.includes.call(p, NaN)
  && !a.includes.call(p, undefined) && names === "hgg";
