var count = 0;
import("dep").then(m => count += m.step);
count;
