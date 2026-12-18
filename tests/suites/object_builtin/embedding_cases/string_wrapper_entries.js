const text = new String("\uD800\uDC00");
const tag = Symbol(),
  setter = v => {
    throw v;
  };
text[3] = 8;
text["03"] = 9;
text[tag] = text;
Object.defineProperty(text, "write", { set: setter, enumerable: true });
const all = Object.getOwnPropertyDescriptors(text);
const names = Object.getOwnPropertyNames(text);
const entries = Object.entries(text);
names.join() === "0,1,3,length,03,write" && all[tag].value === text
  && all.write.set === setter && all.write.get === undefined
  && all.length.value === 2 && !all.length.enumerable
  && entries.length === 5 && entries[0][1] === "\uD800"
  && entries[1][1] === "\uDC00" && entries[2][1] === 8
  && entries[3][1] === 9 && entries[4][0] === "write"
  && entries[4][1] === undefined;
