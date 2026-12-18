let log = "", proto = {};
let C = new Proxy(function() {}, {
  get(t, k) {
    if (k !== "prototype") throw k;
    log += "p";
    return proto;
  },
});
try {
  Reflect.construct(Uint8Array, [-1], C);
} catch (e) {
  if (e instanceof RangeError) log += "r";
}
let source = {
  get length() {
    log += "l";
    return 1;
  },
  0: 8,
};
let r = Reflect.construct(Uint8Array, [source], C);
Object.getPrototypeOf(r) === proto && r[0] === 8 && log === "rpl";
