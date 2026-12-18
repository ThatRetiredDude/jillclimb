let parent = { x: 2 };
let o = {
  __proto__: parent,
  x: 9,
  write(n) {
    return super.x = n;
  },
  checked(n) {
    "use strict";
    return super.x = n;
  },
};
let other = {
  set x(n) {
    throw 1;
  },
};
let failed = false;
try {
  o.checked.call(other, 7);
} catch (e) {
  failed = e.name === "TypeError";
}
failed && o.write.call(other, 8) === 8 && o.write(4) === 4 && o.x === 4
  && parent.x === 2;
