import "self";
import "leaf";
import * as b from "leaf";
import * as a from "self";
for (let i = 0; i < 64; ++i) effects = { previous: effects };
effects = { previous: effects, a, b };
