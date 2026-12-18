let a = [], reads = 0;
let value = {
  valueOf() {
    reads++;
    Object.freeze(a);
    return 0;
  },
};
Reflect.set(a, "length", value) && reads === 2
  && !Reflect.set(a, "length", value) && reads === 2
  && Reflect.defineProperty(a, "length", { value }) && reads === 4;
