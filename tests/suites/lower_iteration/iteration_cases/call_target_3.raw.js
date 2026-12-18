let n=0; function f(){n=10*n+3; throw 17}
         let xs={ [Symbol.iterator](){return this},
             next(){n=1; return {get value(){n=10*n+2}}},
             return(){n=9; return {}} };
         try{for(f() of xs){n=0}}catch(e){n===123 && e instanceof ReferenceError}