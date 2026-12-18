globalThis.effects = 0;
let status = "", results = [];
const load = () =>
  import("dep").then(
    value => {
      status += "+";
      results.push(value);
    },
    reason => {
      status += "-";
      results.push(reason);
    },
  );
load();
