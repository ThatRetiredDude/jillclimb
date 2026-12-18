// Release both dormant imports after all four previously queued deliveries.
function check() {
  first.advance();
  return trace === "PMRTAB" && starts === 1 && first === second
    && second.n === 42;
}
gate.resolve(40);
trace === "PMRT" && starts === 1 && !first && !second;
