"use strict";
let a = new Uint8Array(1);
try {
  delete a[-0];
  false;
} catch (e) {
  e instanceof TypeError && delete a[1];
}
