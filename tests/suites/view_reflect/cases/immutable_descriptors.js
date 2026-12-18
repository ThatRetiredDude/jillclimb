var a = new Uint8Array(new Uint8Array([7]).buffer.transferToImmutable());
var d = Reflect.getOwnPropertyDescriptor(a, 0),
  bad = {
    valueOf() {
      throw 4;
    },
  };
d.value === 7 && !d.configurable && !d.writable && d.enumerable
  && Reflect.defineProperty(a, 0, {
    value: 7,
    configurable: false,
    writable: false,
  }) && !Reflect.defineProperty(a, 0, { value: 263 })
  && !Reflect.defineProperty(a, 0, { value: bad })
  && !Reflect.defineProperty(a, 0, { enumerable: false })
  && !Reflect.defineProperty(a, 0, { writable: true })
  && !Reflect.defineProperty(a, 0, {
    get() {
      return 7;
    },
  }) && !Reflect.defineProperty(a, 1, {}) && Object.freeze(a) === a
  && Object.isFrozen(a) && Object.keys(a)[0] === "0";
