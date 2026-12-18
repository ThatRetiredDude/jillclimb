(() =>
  import.defer(
    {
      toString() {
        return "dep";
      },
    },
    {
      get with() {
        return {};
      },
    }
  ))();
