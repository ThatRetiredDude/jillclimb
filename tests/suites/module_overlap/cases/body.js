const i = gates.length, meta = import.meta;
tokens.push(meta);
log += "S" + i;
try {
  let received = await new Promise((yes, no) => {
    gates.push(bad => bad ? no(meta) : yes(meta));
  });
  if (received !== meta) throw "identity";
  log += "F" + i;
} finally {
  log += "A" + i;
  await 0;
  if (meta !== import.meta) throw "metadata";
  log += "B" + i;
}
