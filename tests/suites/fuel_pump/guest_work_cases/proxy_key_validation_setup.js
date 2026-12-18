const keys = Array.from({ length: 128 }, (_, i) => "name" + i);
const target = Object.preventExtensions(
  Object.fromEntries(keys.map(k => [k, 1])),
);
let calls = 0, list = keys;
const proxy = new Proxy(target, {
  ownKeys() {
    ++calls;
    return list;
  },
});
function rejects(extra) {
  list = extra;
  try {
    Reflect.ownKeys(proxy);
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
}
