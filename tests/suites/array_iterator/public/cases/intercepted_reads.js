var first = true, token = {}, caught = 0, second, it;
var src = new Proxy(
  {},
  {
    has() {
      throw 7;
    },
    get(t, k, r) {
      if (r !== src) throw 6;
      if (k === "length") {
        if (first) {
          first = false;
          throw token;
        }
        return 2;
      }
      if (k === "0") {
        second = it.next().value;
        throw src;
      }
      if (k === "1") return 42;
      throw 5;
    },
  },
);
Reflect.get = function() {
  throw 4;
};
it = Array.prototype.entries.call(src);
try {
  it.next();
} catch (e) {
  if (e === token) caught++;
}
try {
  it.next();
} catch (e) {
  if (e === src) caught++;
}
caught === 2 && second[0] === 1 && second[1] === 42 && it.next().done;
