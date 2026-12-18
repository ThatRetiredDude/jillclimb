(() =>
  import("dep", {
    with: {
      get [Symbol()]() {
        throw 2;
      },
    },
  }))();
