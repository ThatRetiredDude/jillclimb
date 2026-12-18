let n = 0,
  p = new Proxy(
    {},
    {
      ownKeys() {
        return {
          length: 1,
          get 0() {
            n++;
            try {
              if (n < 32) Object.getOwnPropertyNames(p);
            } catch (e) {
              return "caught";
            }
            return "x";
          },
        };
      },
    },
  );
Object.getOwnPropertyNames(p)[0] === "x" && n === 32;
