function value(v) {
  if (v === undefined) return "undefined";
  if (v === null) return "null";
  if (typeof v === "boolean") return String(v);
  if (typeof v === "number") {
    if (Number.isNaN(v)) return "NaN";
    const bits = new DataView(new ArrayBuffer(8));
    bits.setFloat64(0, v);
    return "f64:" + bits.getUint32(0).toString(16).padStart(8, "0")
      + bits.getUint32(4).toString(16).padStart(8, "0");
  }
  if (typeof v === "string") {
    let result = "utf16:";
    for (let i = 0; i < v.length; ++i) {
      result += v.charCodeAt(i).toString(16).padStart(4, "0");
    }
    return result;
  }
  throw new Error("unexpected oracle value");
}

// Select the eval context independently of each CLI's own strictness.
const directive = strict ? "'use strict';" : "";
const evaluate = Function("source", "probe", directive + "return eval(source)");
function run(index, source) {
  let calls = 0;
  function probe(arg, fail) {
    console.log(index + " call:" + value(arg));
    ++calls;
    if (fail === true) throw arg;
    return calls;
  }
  let result;
  try {
    result = evaluate(source, probe);
  } catch (e) {
    if (e instanceof SyntaxError) {
      // These templates have the same early errors as function bodies.
      // A runtime SyntaxError, such as invalid JSON, is a guest throw.
      try {
        Function(directive + source);
      } catch (early) {
        if (early instanceof SyntaxError) return "error:SyntaxError";
        throw early;
      }
    }
    if (e instanceof Error) return "throw:" + e.name;
    return "throw:" + value(e);
  }
  return "normal:" + value(result);
}
