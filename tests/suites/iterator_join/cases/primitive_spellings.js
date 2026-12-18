const nil = {
    toString() {
      return null;
    },
  },
  missing = {
    toString() {
      return undefined;
    },
  };
const source = [
  1,
  null,
  undefined,
  false,
  -0,
  0n,
  76543210987654321n,
  nil,
  missing,
];
const got = source.values().join();
got === "1,,,false,0,0,76543210987654321,null,undefined"
  && [null, undefined].values().join("\ud800") === "\ud800"
  && ["x", "y"].values().join(missing) === "xundefinedy"
  && [1, 2].values().join(null) === "1null2"
  && [].values().join(123n) === "" && [true].values().join() === "true"
  && Iterator.from("a💡b").join(" ") === "a 💡 b";
