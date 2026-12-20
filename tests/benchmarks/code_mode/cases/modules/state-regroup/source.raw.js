const items=load("hits");
const groups=new Map();
for(const row of items) for(const tag of row.tags) {
  const bucket=groups.get(tag) ?? [];
  bucket.push(row.id);
  groups.set(tag,bucket);
}
store("byTag", Object.fromEntries(groups));
text([...groups].map(([tag,ids])=>[tag,ids.length]));
