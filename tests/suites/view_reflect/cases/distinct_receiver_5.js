var a = new Int8Array(0), n = 0;
var value = {
  valueOf: function() {
    n++;
    return 3;
  },
};
Reflect.set(a, 0, value) && Reflect.set(a, 0, value, a)
  && Reflect.set(a, 0, value, undefined) && n === 2;
