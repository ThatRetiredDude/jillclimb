let read = false;
const handler = {
  get apply() {
    read = true;
  },
  get construct() {
    read = true;
  },
};
const args = {
  get length() {
    read = true;
    return 0;
  },
};
function fails(f) {
  try {
    f();
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
const plain = new Proxy({}, handler);
const arrow = new Proxy(() => 1, handler);
if (!fails(() => Proxy({}, handler)) || !fails(() => new Proxy(1, handler)))
  throw 1;
if (!fails(() => Proxy.revocable({}, null))) throw 2;
if (!fails(() => Reflect.apply(plain, null, args))) throw 3;
if (!fails(() => Reflect.construct(arrow, args))) throw 4;
if (!fails(() => Reflect.construct(Object, args, arrow))) throw 5;
if (!fails(() => plain())) throw 6;
if (!fails(() => new plain())) throw 7;
if (!fails(() => Reflect.apply({}, null, args))) throw 8;
!read && typeof plain === "object" && typeof arrow === "function";
