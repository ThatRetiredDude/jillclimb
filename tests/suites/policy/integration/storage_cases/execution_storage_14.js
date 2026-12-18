"use strict";
try {
  let order = "";
  function compare(source) {
    const copy = { ...source };
    const collator = new Intl.Collator("en", { numeric: true });
    return arguments.length === 32 && copy.ok
      && collator.compare(copy.name, arguments[31]) < 0;
  }
  function collect() {
    const input = {
      0: {
        get name() {
          order += "L";
          return { ...{ name: "file2" } }.name;
        },
        ok: true,
      },
      get 31() {
        order += "R";
        return "file10";
      },
      length: 32,
    };
    return Reflect.apply(compare, null, input);
  }
  function forward() {
    return collect();
  }
  forward() && order === "RL";
} catch (e) {
  false;
}
