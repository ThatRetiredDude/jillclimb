const text = "/\u2028\u2029";
const original = new RegExp(text, "v");
const source = original.source;
const restored = new RegExp(source, "v");
source === "\\/\\u2028\\u2029"
  && original.toString() === "/" + source + "/v"
  && text.replace(restored, "ok") === "ok";
