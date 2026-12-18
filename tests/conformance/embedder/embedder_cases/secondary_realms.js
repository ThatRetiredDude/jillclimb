let other = $262.createRealm();
if (other.global.$262 !== other || other.global.Object === Object) throw 1;
if (
  other.global.secret !== undefined || typeof other.global.print !== "function"
) throw 2;
if (
  typeof other.AbstractModuleSource !== "function"
  || other.AbstractModuleSource === $262.AbstractModuleSource
  || "AbstractModuleSource" in other.global
) throw 3;
if (other.IsHTMLDDA === $262.IsHTMLDDA || other.IsHTMLDDA() !== null) throw 4;
let evaluate = other.evalScript;
if (evaluate.call($262, "var secret = 23; this;") !== other.global) throw 5;
if (other.global.secret !== 23 || secret !== 7) throw 6;
let third = evaluate("$262.createRealm()");
if (
  third.global.secret !== undefined
  || third.global.Object === other.global.Object
) throw 7;
if (third.evalScript("globalThis.$262") !== third) throw 8;
try {
  evaluate("/*");
  throw 9;
} catch (e) {
  if (e.constructor !== other.global.SyntaxError) throw 10;
}
for (const key of ["$262", "print"]) {
  let d = Object.getOwnPropertyDescriptor(other.global, key);
  if (!d.writable || !d.configurable || d.enumerable) throw 11;
}
if ($262.evalScript.call(other, "this") !== globalThis) throw 12;
