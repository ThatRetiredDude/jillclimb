const raw = Object.create({ key: 1 });
raw.key = 2;
Object.preventExtensions(raw);
let erase = false, trace = "";
const inner = new Proxy(raw, {
  getOwnPropertyDescriptor(t, k) {
    trace += "d";
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
  isExtensible(t) {
    trace += "e";
    return Reflect.isExtensible(t);
  },
});
const outer = new Proxy(inner, {
  deleteProperty() {
    if (erase) delete raw.key;
    return true;
  },
  has() {
    return false;
  },
});
let rejects = 0;
for (const op of ["has", "deleteProperty"]) {
  trace = "";
  try {
    Reflect[op](outer, "key");
  } catch (e) {
    if (
      trace === "de" && e instanceof TypeError
      && e.message.startsWith("Proxy " + op + ":")
      && e.message.includes("non-extensible")
    ) ++rejects;
  }
}
erase = true;
trace = "";
rejects === 2 && Reflect.deleteProperty(outer, "key")
  && !Reflect.has(outer, "key")
  && trace === "dd" && raw.key === 1;
