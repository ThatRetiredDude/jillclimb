var a = new Uint8Array(1);
var v = {
  valueOf: function() {
    throw 9;
  },
};
!Reflect.defineProperty(a, 0, { value: v, writable: false })
  && !Reflect.defineProperty(a, 0, { enumerable: false })
  && !Reflect.defineProperty(a, 0, { configurable: false })
  && !Reflect.defineProperty(a, 0, { get: undefined })
  && !Reflect.defineProperty(a, 2, { value: v })
  && Reflect.defineProperty(a, 0, {});
