let got;
import("dep");
import("dep").then(m => got = m.x);
