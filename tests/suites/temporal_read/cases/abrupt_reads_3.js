const d = new Temporal.PlainDate(2024, 1, 2);
try {
  Temporal.PlainDate.from(new Proxy(d, {}));
  false;
} catch (e) {
  e instanceof TypeError;
}
