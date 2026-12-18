calls === 0 && !("read" in target) && !("read" in fixed)
  && typeof read === "function" && read.length === 1;
