import { ready } from "./dep.js";
await 1;
print(ready);
try {
  while (true) {}
} catch (_) {
  print("caught");
} finally {
  print("late");
}
