const ids=load("ids");
const r=await Promise.all(ids.map(id=>tools.mcp__library__get_note({id})));
text(r.reduce((s,x)=>s+x.structuredContent.rank,0));
