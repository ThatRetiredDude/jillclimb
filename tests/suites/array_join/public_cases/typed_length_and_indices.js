var a = new Uint8Array([7, 8]);
Object.defineProperty(a, "length", { value: 4 });
Uint8Array.prototype[2] = 9;
a.join("-") === "7-8" && Array.prototype.join.call(a, "-") === "7-8--"
  && a.toString === Array.prototype.toString && a.toString() === "7,8";
