var a = new Int8Array(1), n = 240;
var d = {
  get value() {
    if (n) {
      n--;
      Reflect.defineProperty(a, 0, d);
    }
    return 17;
  },
};
Object.defineProperty(a, 0, d) === a && n === 0 && a[0] === 17;
