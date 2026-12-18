let entered = 0, reads = 0;
function C() {
  entered++;
  this.target = new.target;
}
const p = new Proxy(C, {});
Reflect.get = () => {
  throw 1;
};
const instance = new p();
if (instance.target !== p || Object.getPrototypeOf(instance) !== C.prototype)
  throw 2;
function alternate(result) {
  const pair = Proxy.revocable(C, {
    get(t, k, r) {
      if (k !== "prototype" || r !== pair.proxy) throw 3;
      reads++;
      pair.revoke();
      return result;
    },
  });
  return pair.proxy;
}
const marker = {};
const other = alternate(marker);
const provided = Reflect.construct(C, [], other);
if (provided.target !== other || Object.getPrototypeOf(provided) !== marker)
  throw 4;
try {
  Reflect.construct(C, [], alternate(null));
  throw 5;
} catch (e) {
  if (!(e instanceof TypeError)) throw 6;
}
const pair = Proxy.revocable(C, {});
const bound = Function.prototype.bind.call(pair.proxy);
Object.defineProperty(bound, "prototype", {
  get() {
    pair.revoke();
    return 0;
  },
});
try {
  Reflect.construct(C, [], bound);
  throw 7;
} catch (e) {
  if (!(e instanceof TypeError)) throw 8;
}
entered === 2 && reads === 2;
