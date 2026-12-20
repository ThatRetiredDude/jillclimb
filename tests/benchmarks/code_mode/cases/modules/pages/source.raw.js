let cursor="0";
const byId=new Map();
do {
  const page=await tools.mcp__library__search({cursor,limit:8});
  for(const item of page.structuredContent.hits) byId.set(item.id,item);
  cursor=page.structuredContent.next;
} while(cursor!==null);
store("all",[...byId.values()]);
text({unique:byId.size,top:[...byId.values()].sort((a,b)=>b.rank-a.rank).slice(0,4)});
