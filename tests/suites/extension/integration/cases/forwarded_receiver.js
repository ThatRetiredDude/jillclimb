let obj = { give, raise }, ok = false;
if (obj.give() === obj && echo("x") === "x") {
  try {
    obj.raise();
  } catch (v) {
    ok = v === obj;
  }
}
ok;
