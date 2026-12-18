import * as ns from "1";
import * as target from "4";
if (ns.same !== target || "clash" in ns || "default" in ns) throw 1;
if (Object.keys(ns).length !== 1 || Reflect.ownKeys(target).length !== 1)
  throw 2;
