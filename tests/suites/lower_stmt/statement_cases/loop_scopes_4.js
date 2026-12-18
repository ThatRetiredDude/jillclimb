let i = 5;
try {
  for (let i = i; false;);
} catch {
  i += 2;
}
i;
