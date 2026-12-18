import "leaf";
import "dep" with { type: "text", mode: "one" };
import "dep" with { mode: "text" };
import "dep" with { type: "json" };
import * as original from "dep";
import "d\u0065p" with { type: "text" };
Promise.all([import("dep", { with: { type: "text" } }), import("dep")])
  .then(([a, b]) => globalThis.same = a === original && b === original);
