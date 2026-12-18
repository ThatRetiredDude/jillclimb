let log = "";
const pair = Proxy.revocable(
  {},
  {
    get(target, key, receiver) {
      if (key !== Symbol.iterator || receiver !== input) throw 1;
      log += "i";
      return function() {
        if (this !== input || arguments.length) throw 2;
        log += "o";
        return [7].values();
      };
    },
  },
);
const input = Object.create(pair.proxy);
const h = Iterator.concat(input);
pair.revoke();
const opts = Object.create(new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== opts) throw 3;
      log += k;
      return k === "mode" ? "longest" : [2, 3];
    },
  },
));
const z = Iterator.zip([h, []], opts), row = z.next().value;
log === "imodepaddingo" && row[0] === 7 && row[1] === 3 && z.next().done;
