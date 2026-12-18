let s = "",
  p = new Proxy(
    { length: 3, 1: 7 },
    {
      has(t, k) {
        s += "h" + k;
        return k in t;
      },
      get(t, k, r) {
        if (r !== p) throw 1;
        s += "g" + k;
        return t[k];
      },
    },
  ),
  a = Array.prototype;
