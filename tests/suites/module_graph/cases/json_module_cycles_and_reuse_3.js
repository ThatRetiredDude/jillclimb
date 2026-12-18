import { value } from "0";
globalThis.early = value === undefined;
JSON.parse = function() {
  throw 1;
};
Object.defineProperty(Object.prototype, "b", {
  set() {
    throw 2;
  },
});
