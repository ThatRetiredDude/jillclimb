Reflect.ownKeys(proxy)[127] === "name127"
  && rejects(["a", "a"]) && rejects([...keys, keys[0]])
  && rejects([...keys, "extra"]) && calls === 4;
