let chars = Object.preventExtensions(new String("x"));
Object.defineProperties(chars, { 0: { value: "x" }, length: { value: 1 } });
let cause;
try {
  Object.defineProperties(chars, { 0: { value: "z" } });
} catch (e) {
  cause = e;
}
cause instanceof TypeError && chars[0] === "x";
