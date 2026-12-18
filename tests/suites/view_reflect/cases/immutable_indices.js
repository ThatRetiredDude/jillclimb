var a = new Int8Array(new ArrayBuffer(1).transferToImmutable()),
  r = Proxy.revocable({}, {});
r.revoke();
var value = {
  valueOf() {
    throw 1;
  },
};
var x = (a[0] = value);
x === value && a[0] === 0 && !Reflect.set(a, 0, value)
  && !Reflect.set(a, 0, value, r.proxy) && !Reflect.set(a, "-0", value, r.proxy)
  && !Reflect.set(a, 3, value) && !Reflect.set(a, NaN, value)
  && !Reflect.set(new Int8Array(1), 0, 0, a) && Reflect.set(a, "01", value)
  && a["01"] === value;
