a: for (using x of it) {
  log = log * 10 + 1;
  if (step === 1) continue a;
  break a;
}
log;
