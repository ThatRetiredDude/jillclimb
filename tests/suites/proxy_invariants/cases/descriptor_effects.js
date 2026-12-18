const key = "x", raw = {}, marker = {};
let log = "", result = 3;
const target = new Proxy(raw, {
  getOwnPropertyDescriptor(t, k) {
    log += "o";
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
  isExtensible(t) {
    log += "e";
    return Reflect.isExtensible(t);
  },
});
const proxy = new Proxy(target, {
  getOwnPropertyDescriptor() {
    log += "g";
    return result;
  },
  defineProperty() {
    log += "d";
    return false;
  },
});
function rejected(reason, trace) {
  log = "";
  try {
    Reflect.getOwnPropertyDescriptor(proxy, key);
  } catch (e) {
    return log === trace && e instanceof TypeError
      && e.message.includes(reason);
  }
  return false;
}
if (
  Reflect.defineProperty(proxy, key, {}) || log !== "d"
  || !rejected("object or undefined", "g")
) throw 1;
result = {
  get configurable() {
    log += "c";
    Object.defineProperty(raw, key, { value: 1 });
    return false;
  },
  value: 1,
};
if (!rejected("missing", "goec")) throw 2;
result = undefined;
if (!rejected("non-configurable", "go")) throw 3;
result = {
  get enumerable() {
    log += "a";
    throw marker;
  },
};
log = "";
let caught;
try {
  Reflect.getOwnPropertyDescriptor(proxy, key);
} catch (e) {
  caught = e;
}
caught === marker && log === "goea";
