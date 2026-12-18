let key,
  p = new Proxy(
    {},
    {
      set(t, k, v, r) {
        key = k;
        return v === 2 && r === p;
      },
    },
  );
Reflect.set(p, 176543, 2) && typeof key === "string" && Number(key) === 176543;
