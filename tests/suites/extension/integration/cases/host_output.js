const O = Object, A = Array, B = ArrayBuffer;
const poison = () => {
  throw 1;
};
const input = {
  __proto__: { 1: true },
  get 0() {
    throw 2;
  },
};
O.defineProperty(O.prototype, "text", { set: poison });
O.defineProperty(A.prototype, "0", { set: poison });
Map.prototype.set = Map.prototype.get = poison;
WeakMap.prototype.set = WeakMap.prototype.get = poison;
Map = WeakMap = poison;
Object = Array = ArrayBuffer = poison;
const list = emit(input);
const item = list[0];
A.isArray(list)
  && list.length === 1
  && O.getPrototypeOf(list) === A.prototype
  && O.getPrototypeOf(item) === O.prototype
  && O.keys(item).join(",") === "__proto__,text,bytes"
  && O.getPrototypeOf(item.child) === input
  && item.child[0] === input
  && !Reflect.set(item, "child", null)
  && !Reflect.deleteProperty(item, "child")
  && item.__proto__ === input
  && item.text === "a\0🪁"
  && O.getPrototypeOf(item.bytes) === B.prototype
  && new Uint8Array(item.bytes).join(",") === "0,128,255";
