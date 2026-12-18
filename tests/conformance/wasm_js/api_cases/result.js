var wasmResult;
add_completion_callback((tests, status) => {
  const errors = [];
  if (status.status !== status.OK)
    errors.push("harness error " + status.status + " " + status.message);
  for (const t of tests) {
    if (t.status !== t.PASS)
      errors.push(t.status + " " + t.name + " " + t.message);
  }
  wasmResult = errors.length ? errors.join("\n") : String(tests.length);
});
