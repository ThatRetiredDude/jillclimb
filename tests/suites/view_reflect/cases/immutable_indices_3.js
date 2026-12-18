var t = new Uint8Array(0),
  r = {},
  v = {
    valueOf() {
      throw 9;
    },
  };
Reflect.set(t, "NaN", v, r) && !("NaN" in r) && Reflect.set(t, 0, v, r);
