//@ check-fail
//@ diagnostic-span: 13..60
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
    let _ = list(host, heap, stack, target, args);
    let _ = resume(host, heap, stack, target, next, result).await;
    //~^ ERROR E0061
}
