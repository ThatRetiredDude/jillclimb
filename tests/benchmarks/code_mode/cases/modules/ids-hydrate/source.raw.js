const index=await tools.exec_command({cmd:"cat note-ids.json"});
const ids=JSON.parse(index.output);
const notes=await Promise.all(ids.map(id=>tools.mcp__library__get_note({id})));
text(notes.map(r=>r.structuredContent.title));
