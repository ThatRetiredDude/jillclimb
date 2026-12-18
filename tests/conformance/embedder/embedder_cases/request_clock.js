const start = Date.now();
const next = new Date().getTime();
const child = $262.createRealm().evalScript("Date.now()");
import("./clock.js").then(m => {
  const end = Date.now();
  if (start === 0 && next === 1 && child === 2 && m.time === 3 && end === 4)
    print("Test262:AsyncTestComplete");
  else print("Test262:AsyncTestFailure:unexpected time");
});
