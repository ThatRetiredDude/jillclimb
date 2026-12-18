if (!delete globalThis.alias) throw 1;
let log = "";
Object.setPrototypeOf(
  globalThis,
  new Proxy(
    {},
    {
      has(t, key) {
        if (key === "alias") log += "h";
        return false;
      },
      set(t, key, value, receiver) {
        if (receiver === globalThis && key === "alias") log += "s" + value();
        return false;
      },
    },
  ),
);
{
  function alias() {
    return 7;
  }
}
log === "hs7" && !Object.hasOwn(globalThis, "alias");
