import start, { count, bump } from "1";
import { count as other } from "01";
if (start !== 40 || runs !== 1) throw 1;
bump();
if (count !== 41 || other !== 41) throw 2;
let rejected = false;
try {
  count = 0;
} catch (e) {
  rejected = true;
}
if (!rejected || count !== 41) throw 3;
step = bump;
read = () => other;
