let why = {},
  caught,
  p = new Proxy(
    {},
    {
      ownKeys() {
        return {
          length: 3,
          0: "a",
          1: "a",
          get 2() {
            throw why;
          },
        };
      },
    },
  );
try {
  Object.keys(p);
} catch (e) {
  caught = e;
}
caught === why;
