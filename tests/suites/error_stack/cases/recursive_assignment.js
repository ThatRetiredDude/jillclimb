const obj = {};
const setter = Object.getOwnPropertyDescriptor(Error.prototype, "stack").set;
Object.defineProperty(obj, "stack", { set: setter });
try {
  obj.stack = "x";
} catch (e) {
  1;
}
