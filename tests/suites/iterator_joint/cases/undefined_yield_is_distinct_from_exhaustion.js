let log = "";
function input(name, live) {
  return {
    next() {
      log += name;
      if (!live)
        return {
          done: true,
          get value() {
            throw 1;
          },
        };
      live = false;
      return {
        get value() {
          log += "v";
        },
      };
    },
    return() {
      log += name;
      throw 2;
    },
  };
}
const a = Iterator.zip([input("a", true), input("b"), input("c")], {
  mode: "strict",
});
let typed = false;
try {
  a.next();
} catch (e) {
  typed = e instanceof TypeError;
}
if (!typed || !a.next().done || log !== "avbca") throw 3;
log = "";
const b = Iterator.zipKeyed(
  { x: input("x"), y: input("y", true), z: input("z") },
  { mode: "longest" },
);
const row = b.next();
!row.done && Object.keys(row.value).join("") === "xyz"
  && row.value.x === undefined && row.value.y === undefined
  && row.value.z === undefined
  && b.next().done && b.next().done && log === "xyvzy";
