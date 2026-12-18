var a = new Uint8Array(0);
var v = {
  toString: function() {
    throw 1;
  },
};
Reflect.preventExtensions(a, v) && Object.preventExtensions(a, v) === a;
