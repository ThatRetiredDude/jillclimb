const picked=load("picked");
text(picked.sort((a,b)=>b.rank-a.rank).slice(0,3).map(d=>d.title));
