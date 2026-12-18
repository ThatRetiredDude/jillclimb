let t = {}, p = new Proxy(t, {});
Reflect.setPrototypeOf(p, null) && Reflect.getPrototypeOf(t) === null
  && Reflect.isExtensible(p) && Reflect.preventExtensions(p)
  && !Reflect.isExtensible(t);
