let tag = {},
  ctor = new Proxy(function() {}, {
    get() {
      throw tag;
    },
  });
try {
  Reflect.construct(Array, [-1], ctor);
  false;
} catch (e) {
  e === tag;
}
