const d = Promise.withResolvers(), reason = {};
let trace = 0;
function watch(n) {
  d.promise.catch(x => {
    if (x === reason) trace = trace * 10 + n;
  });
}
watch(1);
const proxy = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k !== "then" || r !== receiver) throw 8;
      d.resolve(77);
      d.reject(88);
      watch(2);
      throw reason;
    },
  },
);
const receiver = Object.create(proxy);
Reflect.get = null;
d.resolve(receiver);
watch(3);
trace;
