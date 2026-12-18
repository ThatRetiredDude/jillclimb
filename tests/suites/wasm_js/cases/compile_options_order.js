const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
const failure = {};
function poison() {
  throw 1;
}
Object.groupBy =
  Object.values =
  Reflect.get =
  String.prototype.toWellFormed =
    poison;
let log = "";
const options = {
  get builtins() {
    log += "b";
    return {
      *[Symbol.iterator]() {
        try {
          yield {
            [Symbol.toPrimitive](hint) {
              log += hint;
              throw failure;
            },
          };
        } finally {
          log += "r";
          throw 2;
        }
      },
    };
  },
  get importedStringConstants() {
    log += "c";
  },
};
// A bad buffer brand must fail without reading the dictionary.
try {
  WebAssembly.validate(null, options);
  throw failure;
} catch (e) {
  if (!(e instanceof TypeError) || log !== "") throw e;
}
try {
  WebAssembly.validate(bytes, options);
} catch (e) {
  if (e === failure) log += "e";
}
const duplicate = WebAssembly.validate(bytes, {
  builtins: ["\ud800", "\ufffd"],
  get importedStringConstants() {
    log += "n";
    return {
      toString() {
        log += "s";
        return "ns";
      },
    };
  },
});
log === "bstringrens" && !duplicate
  && WebAssembly.validate(bytes, { builtins: [null, undefined, "__proto__"] });
