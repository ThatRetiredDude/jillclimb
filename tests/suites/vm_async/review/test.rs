//! Fault injection around overlapping asynchronous guest evaluations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io::{self, Write};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Host, Policy, Pristine, Program, Realm, Value, compile,
};

macro_rules! storage {
    ($name:ident,$method:ident,$entry:ty) => {
        type $name = Storage<$entry>;
        async fn $method(&self, count: usize) -> Result<Self::$name, Self::Error> {
            self.storage(stringify!($method), count).await
        }
    };
}

const SCRIPT: &str = r#"
    let trace=0;
    async function step(n){
        try {
            const a=await n;
            const b=await Promise.resolve(a);
            return b+1;
        } catch(e) {return 8}
    }
    step(3).then(n=>{trace=trace*10+n});
    step(5).then(n=>{trace=trace*10+n});
    trace;
"#;

struct Probe {
    seen: Mutex<Vec<&'static str>>,
    mode: Mode,
    position: usize,
    live: Arc<AtomicUsize>,
    cancel: AtomicBool,
}

impl Probe {
    fn new(mode: Mode, position: usize) -> Self {
        Self {
            mode,
            position,
            seen: Mutex::new(Vec::new()),
            live: Arc::new(AtomicUsize::new(0)),
            cancel: AtomicBool::new(false),
        }
    }
    async fn storage<T>(&self, kind: &'static str, mut count: usize) -> io::Result<Storage<T>>
    where
        T: Default,
    {
        let position = {
            let mut seen = self.seen.lock().unwrap();
            let position = seen.len();
            seen.push(kind);
            position
        };
        if position == self.position {
            match self.mode {
                Mode::Normal => {}
                Mode::Short => count = if count == 0 { 1 } else { count - 1 },
                Mode::Long => count += 1,
                Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
                Mode::Cancel | Mode::Drop => pending::<()>().await,
            }
        }
        let data = jillclimb_host::storage(count).map_err(io::Error::other)?;
        self.live.fetch_add(1, Relaxed);
        Ok(Storage {
            data,
            live: Arc::clone(&self.live),
        })
    }
}

impl Host for Probe {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}
impl jillclimb_interpreter::ExtensionHost for Probe {}
jillclimb_host::implement_storage!(Probe => storage);

#[derive(Clone, Copy, Debug)]
enum Mode {
    Normal,
    Short,
    Long,
    Refuse,
    Cancel,
    Drop,
}

struct Storage<T> {
    data: Vec<T>,
    live: Arc<AtomicUsize>,
}
impl<T> AsRef<[T]> for Storage<T> {
    fn as_ref(&self) -> &[T] {
        &self.data
    }
}
impl<T> AsMut<[T]> for Storage<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.data
    }
}
impl<T> Drop for Storage<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Relaxed);
    }
}

async fn evaluate(
    realm: &Realm<'_, Probe>,
    source: &Program<Vec<u8>>,
) -> Result<(), ExecutionError<io::Error>> {
    assert_eq!(realm.execute(source).await?, Value::Number(0.0));
    for _ in 0..6 {
        assert!(realm.run_next_job().await?);
    }
    assert!(!realm.run_next_job().await?);
    Ok(())
}

fn replay(template: &Pristine<Probe>, source: &Program<Vec<u8>>, policy: &Policy, probe: &Probe) {
    let realm = Realm::from_template(probe, policy, template);
    {
        let mut request = pin!(evaluate(&realm, source));
        let mut cx = Context::from_waker(Waker::noop());
        let result = request.as_mut().poll(&mut cx);
        match probe.mode {
            Mode::Normal => assert!(matches!(result, Poll::Ready(Ok(()))), "{result:?}"),
            Mode::Short | Mode::Long => assert!(
                matches!(
                    result,
                    Poll::Ready(Err(ExecutionError::Fault(Fault::Capacity)))
                ),
                "{result:?}"
            ),
            Mode::Refuse => assert!(
                matches!(result,Poll::Ready(Err(ExecutionError::Fault(Fault::Host(e)))) if e.kind()==io::ErrorKind::OutOfMemory)
            ),
            Mode::Cancel | Mode::Drop => {
                assert!(result.is_pending());
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ));
                if matches!(probe.mode, Mode::Cancel) {
                    probe.cancel.store(true, Relaxed);
                    assert!(matches!(
                        request.as_mut().poll(&mut cx),
                        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                    ));
                }
            }
        }
    }
    if matches!(probe.mode, Mode::Normal) {
        let query = run(compile(&Local, "trace", CompileOptions::default(), policy)).unwrap();
        let size = probe.seen.lock().unwrap().len();
        assert_eq!(run(realm.execute(&query)).unwrap(), Value::Number(46.0));
        probe.seen.lock().unwrap().truncate(size);
    } else if probe.seen.lock().unwrap()[probe.position] == "suspensions" {
        probe.cancel.store(false, Relaxed);
        assert!(matches!(
            run(realm.run_next_job()),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    drop(realm);
    assert_eq!(probe.live.load(Relaxed), 0);
}

/// Every storage request made while two guest calls park and resume is
/// fallible. Cancellation excludes re-entry and frees all owned buffers.
#[test]
fn await_storage_failures() {
    let source = run(compile(
        &Local,
        SCRIPT,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let setup = Probe::new(Mode::Normal, usize::MAX);
    let template = run(Pristine::new(&setup, &Policy::default())).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let reference = Probe::new(Mode::Normal, usize::MAX);
        replay(&template, &source, &policy, &reference);
        let seen = reference.seen.into_inner().unwrap();
        assert!(seen.contains(&"suspensions"));
        assert!(seen.contains(&"job_buffer"));
        writeln!(std::io::stdout(), "{} requests {seen:?}", seen.len()).unwrap();
        for position in 0..seen.len() {
            for mode in [
                Mode::Short,
                Mode::Long,
                Mode::Refuse,
                Mode::Cancel,
                Mode::Drop,
            ] {
                let probe = Probe::new(mode, position);
                replay(&template, &source, &policy, &probe);
                assert_eq!(probe.seen.into_inner().unwrap(), seen[..=position]);
            }
        }
    }
}
