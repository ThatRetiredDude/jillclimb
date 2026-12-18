const a = [], max = 2 ** 32 - 1;
a.length = max;
let overflow = false;
try {
  a.splice(max, 0, "last");
} catch (e) {
  overflow = e instanceof RangeError
    && e.message === "array length must be an integer from 0 to 4,294,967,295";
}
Object.defineProperty(a, "length", { writable: false });
const token = {},
  value = {
    valueOf() {
      throw token;
    },
  };
let refused = !Reflect.set(a, "length", value), forwarded = false;
try {
  Reflect.defineProperty(a, "length", { value });
} catch (e) {
  forwarded = e === token;
}
overflow && refused && forwarded && a.length === max && a[max] === "last";
