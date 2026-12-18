let log = "",
  inner = new Proxy(
    { x: 2 },
    {
      ownKeys() {
        log += "i";
        return ["x"];
      },
    },
  );
let outer = new Proxy(inner, {
  ownKeys() {
    log += "o";
    return ["y", "x"];
  },
});
Object.values(outer)[0] === 2 && log === "oi";
