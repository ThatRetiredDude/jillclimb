const result = it.next(17);
result.done && result.value === 17 && trace === "KGSF"
  && receiver.saved === 17 && !("y" in receiver);
