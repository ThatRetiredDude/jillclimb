// Mismatches have one payload-free diagnostic after all descriptor reads.
const mismatch = "invalid Proxy ownKeys result for the target";
const key = "\ud888", marker = {}, hidden = Symbol("private-key");
let target = { first: 1 };
Object.defineProperty(target, key, { value: 2 });
Object.preventExtensions(target);
let log = "", shouldThrow = true;
const inner = new Proxy(target, {
  getOwnPropertyDescriptor(t, k) {
    log += k;
    if (k === key && shouldThrow) throw marker;
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
});
const outer = new Proxy(inner, {
  ownKeys() {
    return [];
  },
});
try {
  Reflect.ownKeys(outer);
  throw 1;
} catch (e) {
  if (e !== marker || log !== "first" + key) throw 2;
}
shouldThrow = false;
try {
  Reflect.ownKeys(outer);
  throw 3;
} catch (e) {
  if (!(e instanceof TypeError) || e.message !== mismatch) throw 4;
}
const secret = Object.freeze({ [hidden]: 0 });
try {
  Reflect.ownKeys(new Proxy(secret, {
    ownKeys() {
      return [];
    },
  }));
  throw 5;
} catch (e) {
  if (!(e instanceof TypeError) || e.message !== mismatch) throw 6;
}
const extra = new Proxy(target, {
  ownKeys() {
    return [key, "first", "x", "y"];
  },
});
try {
  Reflect.ownKeys(extra);
  throw 7;
} catch (e) {
  if (!(e instanceof TypeError) || e.message !== mismatch) throw 8;
}
const replaced = new Proxy(target, {
  ownKeys() {
    return [key, "x"];
  },
});
try {
  Reflect.ownKeys(replaced);
  throw 9;
} catch (e) {
  if (!(e instanceof TypeError) || e.message !== mismatch) throw 10;
}
true;
