let t = { x: 1 },
  h = {
    defineProperty(t, k, d) {
      return k === "x" && d.value === 42 && Reflect.ownKeys(d).length === 1;
    },
  };
Reflect.set(new Proxy(t, h), "x", 42) && t.x === 1;
