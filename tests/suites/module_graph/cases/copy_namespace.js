let target = {}, later = { after: 5 };
fails(() => Object.assign(target, ns, later), ReferenceError);
if (
  !Object.hasOwn(target, "a") || Object.hasOwn(target, "b")
  || Object.hasOwn(target, "after")
) throw 2;
fails(() => ({ ...ns }), ReferenceError);
fails(() => {
  let { a, ...rest } = ns;
}, ReferenceError);
export var a = 2;
export let b = 4;
let output = {
  set a(v) {
    b += v;
  },
};
Object.assign(output, ns, later);
if (output.b !== 6 || output.after !== 5) throw 3;
let { a: first, ...rest } = ns;
if (
  first !== 2 || rest.b !== 6 || Object.hasOwn(rest, "a")
  || Object.hasOwn(rest, Symbol.toStringTag)
) throw 4;
