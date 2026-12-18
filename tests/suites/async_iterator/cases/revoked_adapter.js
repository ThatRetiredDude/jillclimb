let w, count = 0;
const p = Proxy.revocable(
    {
      next() {
        return { value: 5, done: false };
      },
    },
    {},
  ),
  i = p.proxy;
