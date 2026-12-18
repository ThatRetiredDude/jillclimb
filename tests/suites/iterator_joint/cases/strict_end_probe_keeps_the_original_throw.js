const cause = {};
let log = "";
function input(name) {
  return {
    next() {
      return {
        get done() {
          log += name;
          if (name === "c") throw cause;
          return true;
        },
        get value() {
          throw 1;
        },
      };
    },
    get return() {
      log += name;
      throw 2;
    },
  };
}
const h = Iterator.zip(["a", "b", "c", "d", "e"].map(input), {
  mode: "strict",
});
let thrown;
try {
  h.next();
} catch (e) {
  thrown = e;
}
thrown === cause && log === "abced" && h.next().done;
