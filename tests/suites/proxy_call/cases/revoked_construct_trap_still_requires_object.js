function C() {}
function D() {}
let traps = 0;
const handler = {
  get construct() {
    pair.revoke();
    return new Proxy(C, {
      apply(f, receiver, args) {
        if (
          receiver !== handler || args[0] !== C
          || args[1][0] !== 42 || args[2] !== D
        ) throw 1;
        traps++;
        return 17;
      },
    });
  },
};
const pair = Proxy.revocable(C, handler);
let rejected = false;
try {
  Reflect.construct(pair.proxy, [42], D);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && traps === 1;
