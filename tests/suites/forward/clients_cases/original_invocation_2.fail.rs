//@ check-fail
//@ diagnostic-span: 13..53
use jillclimb_frames::{Stack, StackHost};
use jillclimb_functions::Invocation;
use jillclimb_heap::{ArgumentList, Heap, HeapHost};
use jillclimb_policy::Host;
use jillclimb_value::Value;
use jillclimb_vm_forward::{list, resume, Resume};
pub async fn client<H, C>(
    host: &H, heap: &mut Heap<H>, stack: &mut Stack<'_, H, C>, target: Invocation,
    args: ArgumentList, next: Resume, result: Result<Value, Value>,
)
where H: HeapHost + StackHost<C, StackError = <H as Host>::Error>, C: Copy,
{
    let _ = list(host, heap, stack, target, 3_usize);
    //~^ ERROR E0308
    let _ = resume(host, heap, stack, next, result).await;
}
