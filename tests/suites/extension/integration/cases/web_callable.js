let alias = legacy;
if (alias || Boolean(alias) || typeof alias !== "undefined") throw 1;
if (
  alias != null || undefined != alias || !(alias == undefined)
  || !(null == alias)
) throw 2;
if (
  alias === undefined || alias === null || alias !== legacy
  || (alias ?? 5) !== alias
) throw 3;
if (alias?.(4) !== 4) throw 4;
let derived = { __proto__: alias };
if (!derived || derived == null || typeof derived !== "object") throw 5;
let bound = Function.prototype.bind.call(alias, null, 7);
if (!bound || bound == null || typeof bound !== "function") throw 6;
bound();
