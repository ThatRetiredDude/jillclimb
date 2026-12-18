const F = Intl.RelativeTimeFormat;
const wanted = {};
let reads = 0;
function construct(prototype) {
  const pair = Proxy.revocable(F.bind(null), {
    get(target, name) {
      if (name !== "prototype") throw name;
      pair.revoke();
      return prototype;
    },
  });
  const locales = {
    get length() {
      reads++;
      return 0;
    },
  };
  return Reflect.construct(F, [locales], pair.proxy);
}
const obj = construct(wanted);
let rejected = false;
try {
  construct(null);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && reads === 1 && Object.getPrototypeOf(obj) === wanted
  && F.prototype.format.call(obj, 2, "years") === "in 2 years";
