const value = JSON.parse(text, (k, v, ctx) => {
  visits += k + ":" + (ctx.source ?? "") + ";";
  return v;
});
visits === "first:1e+0;other:-0;:;" && value.first === 1
  && Object.is(value.other, -0);
