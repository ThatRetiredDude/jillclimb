const keys = Reflect.ownKeys(items);
items === alias && items[1].ref === alias[2] && items[1] === box
  && items.a === 40 && items[4294967295] === 20 && items[tag] === 30
  && keys.length === 7 && keys[6] === tag
  && keys.slice(0, 6).join() === "0,1,2,length,4294967295,a"
  && Object.keys(items).join() === "0,2,4294967295,a";
