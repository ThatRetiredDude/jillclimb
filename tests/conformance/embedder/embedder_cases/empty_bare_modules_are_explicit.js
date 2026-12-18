const a = await import("");
if (a !== await import("") || a === await import("x") || Object.keys(a).length)
  throw 1;
