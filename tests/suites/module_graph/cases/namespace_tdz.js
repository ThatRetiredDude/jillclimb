import * as ns from "0";
import { later as alias } from "0";
if (!("later" in ns) || !("later" in Object.create(ns))) throw 1;
if (
  Reflect.ownKeys(ns).length !== 4 || ns.before !== undefined || ns.f() !== 42
) throw 2;
try {
  ns.later;
  throw 3;
} catch (e) {
  if (!(e instanceof ReferenceError)) throw e;
}
try {
  alias;
  throw 4;
} catch (e) {
  if (!(e instanceof ReferenceError)) throw e;
}
try {
  Object.keys(ns);
  throw 5;
} catch (e) {
  if (!(e instanceof ReferenceError)) throw e;
}
try {
  ns.later = 2;
  throw 6;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
try {
  alias = 2;
  throw 7;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
export var before = 1;
export function f() {
  return 42;
}
export const later = 41;
if (ns.before + ns.later !== 42 || alias !== 41) throw 8;
