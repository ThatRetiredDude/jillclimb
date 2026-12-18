import initial, { x, inc } from "2";
import { bag } from "1";
import * as direct from "2";
import * as reexport from "1";
if (bag !== direct || reexport.bag !== direct || direct.x !== x) throw 1;
if (
  inc() !== 41 || reexport.x !== 41 || direct.x !== 41 || x !== 41
  || initial !== 40
) throw 2;
if (Reflect.set(bag, "x", 41) || Reflect.set(bag, "no", 1)) throw 3;
if (!Reflect.defineProperty(bag, "x", { value: 41 })) throw 4;
if (
  Reflect.defineProperty(bag, "x", { value: 42 })
  || Reflect.defineProperty(bag, "x", { writable: false })
) throw 5;
let d = Object.getOwnPropertyDescriptor(bag, "x");
if (!d.writable || !d.enumerable || d.configurable || d.value !== 41) throw 6;
saved = bag;
update = inc;
read = () => x;
