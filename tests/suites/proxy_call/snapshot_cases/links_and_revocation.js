const receiver = {};
const target = (function C() {}).bind(null);
const handler = {
  apply(f, self, args) {
    return this === handler && f === target && self === receiver
      && args[0] === receiver;
  },
  construct(f, args, nt) {
    if (f !== target || nt !== outer) throw 1;
    return args;
  },
};
const pair = Proxy.revocable(target, handler);
const alias = pair.proxy;
const outer = new Proxy(alias, {});
const revoke = pair.revoke.bind(receiver);
const arrow = Proxy.revocable(() => 7, {});
const plain = Proxy.revocable(receiver, {});
arrow.revoke();
plain.revoke();
