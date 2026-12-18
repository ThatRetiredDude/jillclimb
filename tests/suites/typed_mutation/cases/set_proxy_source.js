let a = new Uint8Array(2), log = "";
let source = new Proxy(new Uint8Array(0), {
  get(target, key, receiver) {
    if (receiver !== source) throw 17;
    log += key;
    if (key === "length") return 2;
    return a[0] + 1;
  },
  has() {
    throw 18;
  },
});
a.set(source);
log === "length01" && a[0] === 1 && a[1] === 2;
