const ids = load("ids"), width = load("width"), consume = load("consume");
let count = 0, checksum = 0;
for (let j = 0; j < ids.length; j += width) {
  const replies = await Promise.all(ids.slice(j, j + width).map(
    id => tools.mcp__library__get_note({id})
  ));
  for (const reply of replies) {
    ++count;
    if (consume) {
      const page = reply.structuredContent ?? JSON.parse(reply.content[0].text);
      for (const row of page.rows) checksum += count * (row.index + row.text.length);
    }
  }
}
text([count, checksum]);
