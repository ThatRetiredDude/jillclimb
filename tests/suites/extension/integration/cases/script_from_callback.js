function caller() {
  "use strict";
  let local = 99;
  return script(
    "var v=12; let lex=30; typeof local==='undefined' && this===globalThis ? v+lex : 0",
  );
}
caller();
