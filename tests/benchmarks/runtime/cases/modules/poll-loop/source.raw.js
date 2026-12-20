// Poll the synthetic test task.
let r=await tools.exec_command({cmd:"npm run check",yield_time_ms:300});
let output=r.output;
while(r.session_id!=null){
  r=await tools.write_stdin({session_id:r.session_id,chars:"",yield_time_ms:1000});
  output+=r.output;
}
text({code:r.exit_code,tail:output.slice(-1200)});
