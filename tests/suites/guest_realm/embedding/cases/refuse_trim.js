let writes = 0;
function visit() {
  "use strict";
  const rows = [];
  for (let i = 0; i < 16000; i++) rows[i] = { a: i, b: i + 1 };
  writes++;
  if (this) throw rows[15999].b;
  return rows[15999].b === 16000;
}
Array.prototype.some.bind([0], visit);
