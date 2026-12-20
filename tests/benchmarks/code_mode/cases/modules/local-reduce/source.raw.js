const rows=load("table");
const sums=rows.reduce((a,r)=>{a[r.region]=(a[r.region]||0)+r.price*r.units;return a},{});
text(Object.entries(sums).sort((a,b)=>b[1]-a[1]));
