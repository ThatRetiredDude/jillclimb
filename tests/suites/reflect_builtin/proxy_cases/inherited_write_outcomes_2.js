let receiver = new Proxy(
  {},
  {
    defineProperty() {
      return false;
    },
  },
);
let home = {
  write() {
    "use strict";
    super.x = 1;
  },
};
let rejected = !Reflect.set({}, "x", 1, receiver);
try {
  home.write.call(receiver);
  false;
} catch (e) {
  rejected && e instanceof TypeError && !Object.hasOwn(receiver, "x");
}
