let r = {};
Reflect.set(
  {
    set x(v) {
      this.y = v;
    },
  },
  "x",
  13,
  r,
) && r.y === 13;
