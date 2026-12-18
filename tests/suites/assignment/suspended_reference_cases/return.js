const result = it.return(23);
result.done && result.value === 23 && trace === "KGF"
  && !("saved" in receiver) && !("y" in receiver);
