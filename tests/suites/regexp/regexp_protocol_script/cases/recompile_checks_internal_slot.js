function Custom() {}
Custom.prototype = Object.create(RegExp.prototype);
const rx = Reflect.construct(RegExp, ["a", "i"], Custom);
rx.lastIndex = 7;
const same = RegExp.prototype.compile.call(rx, "z", "y") === rx;
const changed = rx.lastIndex === 0 && rx.sticky && !rx.ignoreCase;
let caught = false;
try {
  RegExp.prototype.compile.call(new Proxy(rx, {}), {
    toString() {
      throw 1;
    },
  });
} catch (e) {
  caught = e instanceof TypeError;
}
same && changed && caught && rx.test("z") && rx.lastIndex === 1;
