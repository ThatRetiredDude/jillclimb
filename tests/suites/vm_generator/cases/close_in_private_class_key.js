let seen = "";
function* events() {
  const value = "outer";
  try {
    for (;;) {
      try {
        const value = "inner";
        (class {
          #field;
          [yield value]() {}
        });
      } catch {}
    }
  } finally {
    seen += value;
  }
}
const it = events(), first = it.next(), last = it.return(42);
for (const event of events()) break;
first.value === "inner" && last.done && last.value === 42
  && seen === "outerouter";
