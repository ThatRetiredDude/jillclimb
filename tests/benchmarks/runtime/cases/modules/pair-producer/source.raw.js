const p=await tools.mcp__library__search({query:"blue",limit:12});
store("picked",p.structuredContent.hits.filter(x=>x.rank>=45));
text(load("picked").length);
