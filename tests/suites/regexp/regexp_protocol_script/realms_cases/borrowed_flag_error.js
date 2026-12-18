const F = create(), proto = F.RegExp.prototype;
const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
const dot = Object.getOwnPropertyDescriptor(proto, "dotAll").get;
if (dot.call(/a/s) !== true) throw 1;
let log = "";
const object = {
  get global() {
    log += "g";
    return true;
  },
  get unicode() {
    log += "u";
    return true;
  },
};
Object.defineProperty(object, "dotAll", { get: dot });
try {
  flags.call(object);
} catch (e) {
  if (e instanceof F.TypeError && !(e instanceof TypeError)) log += "F";
}
log === "gF";
