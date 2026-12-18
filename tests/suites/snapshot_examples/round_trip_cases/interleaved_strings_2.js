let branched = prefix + String.fromCharCode(64, 65);
lookup[text.slice(0, 1024)] === text && text.length === 2048
  && branched.length === 1026 && branched.endsWith("@A")
  && text.codePointAt(1024) === 65544 && text.codePointAt(2044) === 65551
  && text.charCodeAt(2046) === 0xdfff && text.charCodeAt(2047) === 0
  && prefix + text.slice(1024) === text;
