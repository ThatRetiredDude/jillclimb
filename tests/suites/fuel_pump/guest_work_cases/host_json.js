// Replacement methods and a replacement global cannot intercept either call.
const poison = () => {
  throw "replaced";
};
JSON.stringify = JSON.parse = poison;
globalThis.JSON = null;

let order = "";
const encoded = write({
  get item() {
    order += "get";
    return {
      toJSON(key) {
        order += key;
        return parse({
          toString() {
            return "42";
          },
        });
      },
    };
  },
});

// Preserve thrown values by identity and native errors by type.
const marker = {};
const cycle = {};
cycle.self = cycle;
function thrown(f) {
  try {
    f();
  } catch (e) {
    return e;
  }
}

encoded === "{\"item\":42}" && order === "getitem"
  && write(undefined) === undefined
  && thrown(() =>
    write({
      get x() {
        throw marker;
      },
    })
  ) === marker
  && thrown(() =>
    write({
      toJSON() {
        throw marker;
      },
    })
  ) === marker
  && thrown(() => write(cycle)) instanceof TypeError
  && thrown(() => write(1n)) instanceof TypeError
  && thrown(() => parse("{")) instanceof SyntaxError
  && thrown(() =>
    parse({
      toString() {
        throw marker;
      },
    })
  ) === marker;
