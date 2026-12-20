const tool=ALL_TOOLS.find(x=>x.name.endsWith("__read_range"));
text(tool?.signature ?? tool?.description.slice(-1200));
