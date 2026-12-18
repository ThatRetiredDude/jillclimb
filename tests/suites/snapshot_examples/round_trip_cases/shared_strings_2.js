s += "\uDC00";
s.length === 4099 && old.length === 257 && old === s.slice(0, 257)
  && old + "Z" === "\uD800" + "XY".repeat(128) + "Z"
  && s.charCodeAt(0) === 0xd800 && s.codePointAt(4097) === 0x10000;
