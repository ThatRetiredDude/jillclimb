const tool = ALL_TOOLS.find(t=>t.name.endsWith("__get_note"));
const item = await tools[tool.name]({id:load("current")});
text(item.structuredContent.title);
