let sentinel = {}, caught;
let p = new Proxy(
  {},
  {
    ownKeys() {
      return {
        length: 3,
        0: "a",
        1: "a",
        get 2() {
          throw sentinel;
        },
      };
    },
  },
);
try {
  Reflect.ownKeys(p);
} catch (e) {
  caught = e;
}
caught === sentinel && Reflect.ownKeys({ z: 1 })[0] === "z";
