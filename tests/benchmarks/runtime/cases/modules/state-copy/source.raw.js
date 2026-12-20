const a=load("hits");
const b=load("hits");
a[0].title="changed";
store("new",a.slice(0,4));
text([b[0].title,load("new")[0].title,load("unset")===undefined]);
