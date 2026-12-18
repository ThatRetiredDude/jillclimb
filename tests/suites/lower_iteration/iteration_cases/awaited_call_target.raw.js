var n=0;
         let it={ [Symbol.asyncIterator](){return this},
             next(){return {value:1}}, return(){n+=2;return {}} };
         function f(){n+=4}
         async function go(){
             try {for await (f(await Promise.reject(3)) of it) n+=8}
             catch(e){if(e instanceof ReferenceError) n++}
         } go()