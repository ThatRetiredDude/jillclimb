var trace=0, p=Proxy.revocable({},{});
         var key={toString(){trace=trace*10+2;p.revoke();return 'x'}};
         try{p.proxy[key]=(trace=1); false}catch(e){trace===12&&e instanceof TypeError}