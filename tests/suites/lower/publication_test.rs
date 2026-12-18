//! Compiler storage failures must escape without publishing a program.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    CacheReader, Cancellation, CompileError, CompileOptions, ExecutionError, Fault, Goal,
    ImageHost, LowerFrame, LowerHost, Node, NodeHost, ParseFrame, ParseFrameHost, PatternHost,
    PatternSlot, Policy, Realm, Value, VerificationHost, VerificationSlot, compile, export_cache,
    import_cache,
};
use jillclimb_host::{Local, run, storage};

macro_rules! slots {
    ($buffer:ident, $element:ty, $method:ident) => {
        type $buffer = Vec<$element>;
        async fn $method(&self, count: usize) -> Result<Self::$buffer, Refused> {
            storage(count).map_err(|_| Refused {
                purpose: stringify!($method),
                count,
            })
        }
    };
}

const CHOOSE: &str = include_str!("publication_cases/choose.js");
const RESULT: &str = include_str!("publication_cases/result.js");

#[derive(Default)]
struct Changing {
    views: Arc<AtomicUsize>,
    shorten: Option<usize>,
    cancelled: AtomicBool,
    refuse: bool,
}

impl Cancellation for Changing {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl PatternHost for Changing {
    type Error = Refused;
    slots!(PatternBuffer, PatternSlot, regexp_pattern);
}

impl ParseFrameHost for Changing {
    type Error = Refused;
    slots!(ParseFrames, ParseFrame, parse_frames);
}

impl NodeHost for Changing {
    type Error = Refused;
    slots!(ParseNodes, Node, parse_nodes);
}

impl LowerHost for Changing {
    type Error = Refused;
    slots!(LowerFrames, LowerFrame, lower_frames);
}

impl ImageHost for Changing {
    type Error = Refused;
    type BytecodeBuffer = Image;
    async fn bytecode_buffer(&self, count: usize) -> Result<Image, Refused> {
        let refusal = || Refused {
            purpose: "bytecode",
            count,
        };
        let image = Image {
            bytes: storage(count).map_err(|_| refusal())?,
            views: Arc::clone(&self.views),
            shorten: self.shorten,
        };
        if self.refuse {
            let mut resumed = false;
            poll_fn(|cx| {
                if resumed {
                    return Poll::Ready(());
                }
                resumed = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            return Err(refusal());
        }
        Ok(image)
    }
}

impl VerificationHost for Changing {
    type Error = Refused;
    slots!(VerificationSlots, VerificationSlot, verification_slots);
}

struct Image {
    bytes: Vec<u8>,
    views: Arc<AtomicUsize>,
    shorten: Option<usize>,
}

impl AsRef<[u8]> for Image {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl AsMut<[u8]> for Image {
    fn as_mut(&mut self) -> &mut [u8] {
        let index = self.views.fetch_add(1, Relaxed);
        let end = self.bytes.len() - usize::from(self.shorten == Some(index));
        &mut self.bytes[..end]
    }
}

#[derive(Debug, PartialEq)]
struct Refused {
    purpose: &'static str,
    count: usize,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("storage request refused")
    }
}

impl Error for Refused {}

/// Even a view that changes only for one write must abort compilation.
/// The original and a fresh retry must execute identically after cache import.
#[test]
fn each_mutable_image_view_is_checked() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (goal, source) in [
            (
                Goal::Script,
                format!(
                    include_str!("publication_cases/each_mutable_image_view_is_checked.js.in"),
                    CHOOSE = CHOOSE,
                    RESULT = RESULT
                ),
            ),
            (
                Goal::Module,
                format!(
                    include_str!("publication_cases/each_mutable_image_view_is_checked_2.js.in"),
                    CHOOSE = CHOOSE,
                    RESULT = RESULT
                ),
            ),
        ] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            let mut host = Changing::default();
            let program = run(pin!(compile(&host, &source, options, &policy))).unwrap();
            let writes = host.views.load(Relaxed);
            assert!(writes > usize::try_from(program.layout().instructions).unwrap());
            let original = run(pin!(import_cache(
                &Local,
                &source,
                options,
                &policy,
                &mut export_cache(&program)
            )))
            .unwrap();
            drop(program);
            assert_eq!(Arc::strong_count(&host.views), 1);
            for failed in 0..writes {
                host.shorten = Some(failed);
                host.views.store(0, Relaxed);
                assert!(
                    matches!(
                        run(pin!(compile(&host, &source, options, &policy))),
                        Err(CompileError::Fault(Fault::Capacity))
                    ),
                    "view {failed}"
                );
                assert_eq!(host.views.load(Relaxed), failed + 1);
                assert_eq!(Arc::strong_count(&host.views), 1);
            }
            host.shorten = None;
            let retry = run(pin!(compile(&host, &source, options, &policy))).unwrap();
            drop(source);
            let mut expected = export_cache(&original);
            let mut observed = export_cache(&retry);
            while let Some(record) = expected.next_record().unwrap() {
                assert_eq!(observed.next_record().unwrap(), Some(record));
            }
            assert_eq!(observed.next_record().unwrap(), None);
            let result = run(pin!(Realm::new(&Local, &policy).execute(&original)));
            let again = run(pin!(Realm::new(&Local, &policy).execute(&retry)));
            for result in [result, again] {
                assert!(matches!(
                    (goal, result),
                    (Goal::Script, Ok(Value::Boolean(true)))
                        | (
                            Goal::Module,
                            Err(ExecutionError::Exception(Value::Boolean(true)))
                        )
                ));
            }
        }
    }
}

/// A suspended image reservation can be dropped, cancelled or refused.
/// A refusal must retain the original host cause through the public API.
#[test]
fn suspension_before_emission_retains_the_cause_and_releases_storage() {
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Changing {
            refuse: true,
            ..Changing::default()
        };
        let mut cx = Context::from_waker(Waker::noop());
        for cancel in [false, true] {
            {
                let mut request = pin!(compile(&host, CHOOSE, options, &policy));
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert_eq!(Arc::strong_count(&host.views), 2);
                if cancel {
                    host.cancelled.store(true, Relaxed);
                    assert!(matches!(
                        request.as_mut().poll(&mut cx),
                        Poll::Ready(Err(CompileError::Fault(Fault::Cancelled)))
                    ));
                }
            }
            assert_eq!(Arc::strong_count(&host.views), 1);
        }
        host.cancelled.store(false, Relaxed);
        let err = {
            let mut request = pin!(compile(&host, CHOOSE, options, &policy));
            assert!(request.as_mut().poll(&mut cx).is_pending());
            let Poll::Ready(Err(err)) = request.as_mut().poll(&mut cx) else {
                panic!("lost refusal")
            };
            err
        };
        assert!(matches!(err, CompileError::Fault(Fault::Host(_))));
        assert_eq!(Arc::strong_count(&host.views), 1);
        assert_eq!(host.views.load(Relaxed), 0);
        host.refuse = false;
        let code = run(pin!(compile(&host, CHOOSE, options, &policy))).unwrap();
        let cause = err
            .source()
            .unwrap()
            .source()
            .unwrap()
            .downcast_ref::<Refused>();
        assert_eq!(
            cause,
            Some(&Refused {
                purpose: "bytecode",
                count: code.byte_len()
            })
        );
    }
}
