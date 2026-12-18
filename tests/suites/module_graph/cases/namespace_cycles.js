import * as a from "1";
import { self as b } from "1";
import * as c from "2";
if (a.self !== a || a.other !== c || c.a !== a || b !== a) throw 1;
if (Object.getPrototypeOf(a) !== null || Object.isExtensible(a)) throw 2;
if (a[Symbol.toStringTag] !== "Module") throw 3;
let keys = Reflect.ownKeys(a);
if (
  keys.length !== 3 || keys[0] !== "other" || keys[1] !== "self"
  || keys[2] !== Symbol.toStringTag
) throw 4;
let failed = false;
try {
  a = b;
} catch (e) {
  failed = true;
}
if (!failed) throw 5;
saved = a;
