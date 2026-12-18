import * as empty from "./1.mjs";
import * as ns from "./2.mjs";
globalThis.finish = () => {
  log += Object.getPrototypeOf(empty) === null;
  let keys = Object.keys(ns);
  log += "|" + keys[0] + "|" + keys[1];
};
