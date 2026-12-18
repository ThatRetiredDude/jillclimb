import { assert, assertThrows } from "./assert.js";
assertThrows(SyntaxError, () => {
  throw new SyntaxError();
});
