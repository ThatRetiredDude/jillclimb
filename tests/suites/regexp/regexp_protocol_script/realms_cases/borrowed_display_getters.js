const F = create(), other = F.RegExp.prototype;
const local = RegExp.prototype;
const flags = Object.getOwnPropertyDescriptor(local, "flags").get;
const both = other.flags === "" && local.source === "(?:)";
both && flags.call(other) === ""
  && local.toString.call(other) === "/(?:)/"
  && other.toString.call(local) === "/(?:)/";
