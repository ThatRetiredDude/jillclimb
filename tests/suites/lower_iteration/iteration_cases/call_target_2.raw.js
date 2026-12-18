let n=0; function f(){n++; throw 17}
         try{for((f()) in [1]) n++}catch(e){n===1 && e instanceof ReferenceError}