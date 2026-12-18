let taken = 7, reads = 0;
const getter = () => ++reads;
Object.defineProperty(globalThis, "old", { get: getter, configurable: true });
const allowed = "var fresh; function old() { return 42; }";
const forbidden = allowed + " function Infinity() {}";
function rejected(source, error) {
  try {
    (0, eval)(source);
    return false;
  } catch (e) {
    return e instanceof error && taken === 7 && reads === 0
      && !("fresh" in globalThis)
      && Object.getOwnPropertyDescriptor(globalThis, "old").get === getter;
  }
}
const intact = rejected(forbidden + " var taken;", SyntaxError)
  && rejected(forbidden, TypeError);
(0, eval)(allowed);
intact && reads === 0 && old() === 42
  && Object.getOwnPropertyDescriptor(globalThis, "fresh").configurable;
