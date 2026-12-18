let symbols = Object.getOwnPropertySymbols(ns),
  names = Object.getOwnPropertyNames(ns);
if (symbols.length !== 1 || symbols[0] !== Symbol.toStringTag) throw 2;
if (names.length !== 2 || names[0] !== "a" || names[1] !== "b") throw 3;
if (Object.isFrozen(ns)) throw 4;
fails(() => Object.freeze(ns), TypeError);
fails(() => Object.isSealed(ns), ReferenceError);
fails(() => Object.seal(ns), ReferenceError);
fails(() => Object.hasOwn(ns, "b"), ReferenceError);
fails(() => Object.values(ns), ReferenceError);
fails(() => Object.getOwnPropertyDescriptors(ns), ReferenceError);
export var a;
export let b = 3;
if (!Object.isSealed(ns) || Object.seal(ns) !== ns || Object.isFrozen(ns))
  throw 5;
let d = Object.getOwnPropertyDescriptors(ns);
b = 5;
if (!d.b.writable || d.b.value !== 3 || Object.values(ns)[1] !== 5) throw 6;
