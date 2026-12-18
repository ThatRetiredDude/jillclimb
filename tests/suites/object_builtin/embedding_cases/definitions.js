let attrs = { value: 9 };
let o = Object.create(null, {
  x: attrs,
  get y() {
    attrs.value = 3;
    return attrs;
  },
});
Object.getPrototypeOf(o) === null && o.x === 9 && o.y === 3
  && !Object.getOwnPropertyDescriptor(o, "x").writable;
