import * as b from "1";
import { live, set } from "2";
saved = b;
read = () => live;
const index = ++count;
Promise.resolve(index).then(n => {
  set(73 + n);
  if (b.value !== live) throw 1;
  trace = trace * 10 + n;
});
