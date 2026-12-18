var a = new Uint8Array(1), b = {};
Object.defineProperty(b, "0", {
  set: function() {
    throw 8;
  },
});
!Reflect.set(a, 0, 9, b) && !Reflect.set(a, 0, 9, Object.preventExtensions({}));
