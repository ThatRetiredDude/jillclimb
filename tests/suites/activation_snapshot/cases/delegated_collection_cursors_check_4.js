tail.return = function(v) {
  log += "r";
  return { done: true, value: v };
};
let last = it.return(42);
last.done && last.value === 42 && log === "rf" && it.next().done;
