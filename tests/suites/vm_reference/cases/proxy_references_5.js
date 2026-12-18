"use strict";
var n = 0;
var p = new Proxy(
  {},
  {
    set() {
      return false;
    },
    deleteProperty() {
      return false;
    },
  },
);
try {
  p.x = 5;
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  delete p.x;
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2;
