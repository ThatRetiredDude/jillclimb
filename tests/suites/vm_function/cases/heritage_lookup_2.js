let hits = 0, ok = 0, token = {};
function Parent() {}
Parent.prototype = 42;
try {
  class D extends Parent {
    [++hits]() {}
  }
} catch (e) {
  if (e.name === "TypeError") ok++;
}
let getter = Parent.bind(null);
Object.defineProperty(getter, "prototype", {
  get() {
    throw token;
  },
});
try {
  class D extends getter {
    [++hits]() {}
  }
} catch (e) {
  if (e === token) ok++;
}
try {
  let C = class C extends C {
    [++hits]() {}
  };
} catch (e) {
  if (e.name === "ReferenceError") ok++;
}
ok === 3 && hits === 0;
