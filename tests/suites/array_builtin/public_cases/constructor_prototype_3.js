let ctor = new Proxy(function() {}, {
  get() {
    return null;
  },
});
let a = Reflect.construct(Array, [], ctor);
Array.isArray(a) && Object.getPrototypeOf(a) === Array.prototype;
