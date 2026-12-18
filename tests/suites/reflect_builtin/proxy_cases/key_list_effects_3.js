let s = Symbol(), t = { a: 1 };
t[s] = 2;
Reflect.preventExtensions(t);
let keys = Reflect.ownKeys(new Proxy(t, {
  ownKeys() {
    return [s, "a"];
  },
}));
keys.length === 2 && keys[0] === s && keys[1] === "a";
