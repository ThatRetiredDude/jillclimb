var trace = "",
  copy = src.with(
    {
      get valueOf() {
        trace += src.toReversed().toHex();
        return () => -2;
      },
    },
    {
      valueOf() {
        trace += "v";
        return src.at(3);
      },
    },
  );
trace === "040327v" && copy.toHex() === "272a04";
