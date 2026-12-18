const before = alias.stack;
pair.set.call(err, "after");
before === "before" && alias.stack === "after"
  && pair.get.call(alias) === "" && pair.get.call({}) === undefined;
