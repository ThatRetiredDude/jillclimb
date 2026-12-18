if ("AbstractModuleSource" in globalThis) throw 1;
let c = api.source;
if (c !== api.alias || c.prototype.constructor !== c) throw 2;
if (c.name !== "AbstractModuleSource" || c.length !== 0) throw 3;
if (
  Object.getPrototypeOf(c) !== Function.prototype
  || Object.getPrototypeOf(c.prototype) !== Object.prototype
) throw 4;
let d = Object.getOwnPropertyDescriptor(c, "prototype");
if (d.writable || d.enumerable || d.configurable) throw 5;
let tag = Object.getOwnPropertyDescriptor(c.prototype, Symbol.toStringTag);
if (tag.set !== undefined || !tag.configurable || tag.enumerable) throw 6;
let fake = { __proto__: c.prototype, [Symbol.toStringTag]: "Module" };
if (tag.get.call(fake) !== undefined || tag.get.call(0) !== undefined) throw 7;
try {
  c();
  throw 8;
} catch (e) {
  if (!(e instanceof TypeError)) throw 9;
}
try {
  new c();
  throw 10;
} catch (e) {
  if (!(e instanceof TypeError)) throw 11;
}
c;
