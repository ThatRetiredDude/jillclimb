const obj = JSON.parse({
  toString() {
    ++reads;
    return json;
  },
}, (k, v, ctx) => {
  ++visits;
  if (k && (k !== name || ctx.source !== token)) throw 1;
  return v;
});
reads === 1 && visits === 2 && obj[name].length === 6145
  && obj[name].charCodeAt(6144) === 0xd800;
