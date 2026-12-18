var a = new Uint8Array(1), n = 0;
var key = {
  toString: function() {
    n++;
    return "00";
  },
};
Object.defineProperty(a, key, {
  get: function() {
    return this.x;
  },
});
Reflect.get(a, key, { x: 9 }) === 9 && Object.hasOwn(a, key)
  && !a.propertyIsEnumerable(key) && n === 4;
