let groups, reads = 0;
const pair = Proxy.revocable(
  {},
  {
    get(target, key, receiver) {
      if (receiver !== groups || key !== "v") throw 1;
      reads++;
      pair.revoke();
      return "a";
    },
  },
);
const rx = {
  flags: "",
  exec() {
    return { 0: "x", groups };
  },
};
const replace = RegExp.prototype[Symbol.replace];
groups = Object.create(pair.proxy);
try {
  replace.call(rx, "x", "$<v>$<v>");
  throw 2;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
groups = new Uint8Array([73]);
const direct = replace.call(rx, "x", "$<0>/$<-0>/$<01>");
let keys = "";
groups = new Proxy(groups, {
  get(target, key, receiver) {
    keys += key + ",";
    return Reflect.get(target, key, receiver);
  },
});
reads === 1 && direct === "73//"
  && replace.call(rx, "x", "$<0>/$<1>") === "73/" && keys === "0,1,";
