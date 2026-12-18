let x = 42;
{
  let x = 0;
  try {
    script("let y = x; y") === y && y;
  } catch {
    -1;
  }
}
