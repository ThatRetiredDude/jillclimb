var key = Symbol(),
  trace = 0,
  value = {},
  handler = {
    get(t, k, r) {
      if (k === key && r === child && this === handler) {
        trace = 1;
        return value;
      }
    },
    set(t, k, v, r) {
      if (k === "9" && r === child && v === value) trace = 10 * trace + 2;
      return true;
    },
    deleteProperty(t, k) {
      if (k === key) trace = 10 * trace + 3;
      return true;
    },
  };
var p = new Proxy({}, handler), child = Object.create(p);
Reflect.get = Reflect.set = Reflect.deleteProperty = function() {
  throw 8;
};
child[key] === value && (child[9n] = value) === value
  && delete child[key] && delete p[key] && trace === 123;
