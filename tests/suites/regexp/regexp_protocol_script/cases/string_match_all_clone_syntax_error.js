const rx = /\k<missing>/g;
Object.defineProperty(rx, "flags", { value: "gu" });
let error;
try {
  "".matchAll(rx);
} catch (e) {
  error = e;
}
error !== {} && error instanceof SyntaxError
  && error.message === "invalid backreference";
