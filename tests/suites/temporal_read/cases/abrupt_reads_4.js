try {
  d.toString(new Proxy(
    {},
    {
      get() {
        throw d;
      },
    },
  ));
  false;
} catch (e) {
  e === d;
}
