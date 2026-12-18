let trace = "";
const target = [3, 4];
const args = new Proxy(target, {
  get(t, k, r) {
    if (t !== target || r !== args) throw 1;
    if (k === "length") {
      trace += "L";
      return {
        valueOf() {
          trace += "V";
          return 2;
        },
      };
    }
    if (k === "0") {
      trace += "A";
      t[1] = 5;
      return 6;
    }
    if (k === "1") {
      trace += "B";
      return t[1];
    }
    throw 2;
  },
});
function C(a, b) {
  this.sum = a + b;
  trace += "C";
}
const invalid = new Proxy(() => 0, {});
Reflect.get = () => {
  throw 3;
};
try {
  Reflect.construct(C, args, invalid);
  throw 4;
} catch (e) {
  if (!(e instanceof TypeError)) throw 5;
}
const obj = Reflect.construct(C, args);
C.apply(obj, args);
trace === "LVABCLVABC" && obj.sum === 11;
