let o = {};
Reflect.preventExtensions(o) && !Reflect.set(o, "x", 1);
