let log = "", reason = {}, ok = false;
let attrs = new Proxy(
  {},
  {
    ownKeys() {
      log += "K";
      return [Symbol(), "hidden", "a", "b"];
    },
    getOwnPropertyDescriptor(t, k) {
      log += "D" + k;
      return { configurable: true, enumerable: k !== "hidden" };
    },
    get(t, k, r) {
      if (r !== attrs) throw 1;
      log += "G" + k;
      if (k === "b") throw reason;
      return 13;
    },
  },
);
let options = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== options || k !== "with") throw 2;
      log += "W";
      return attrs;
    },
  },
);
import("dep", options).catch(e => {
  ok = e === reason;
});
