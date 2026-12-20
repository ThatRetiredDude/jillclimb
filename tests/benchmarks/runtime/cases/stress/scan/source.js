const names = [];
for (const tool of ALL_TOOLS) {
  if (/stock|inventory|pickup/i.test(tool.description)) names.push(tool.name);
}
text([ALL_TOOLS.length, names.length, names.slice(-5)]);
