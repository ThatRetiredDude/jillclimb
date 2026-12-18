"use strict";
try {
  delete "ab"[0];
  false;
} catch (e) {
  e instanceof TypeError;
}
