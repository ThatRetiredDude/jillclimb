//! Cross-agent controls for the Test262 host through public jillclimb.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, Policy, Pristine, Realm, Value, compile,
};
use jillclimb_host::{Deadline, Local, conformance_policy, run};
use jillclimb_services::{AgentError, AgentGrant, Services, ShellGrant, Signal, with_agents};

const AGENTS: AgentGrant = AgentGrant::Concurrent { can_block: true };

fn test(source: &str) -> Result<Value, AgentError> {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |services, realm, _| {
            let result = services
                .execute(realm, &program)
                .map_err(AgentError::Execution)?;
            services.drain(realm).map_err(AgentError::Execution)?;
            Ok(result)
        },
    )?
}

/// Each thread races on one block. Preexisting views see changes made by
/// the worker, whose script cannot observe the parent's globals.
#[test]
fn concurrent_updates() {
    let result = test(
        r#"
        const a = $262.agent;
        const block = new SharedArrayBuffer(8);
        const v = new Int32Array(block);
        v[0] = 13;
        globalThis.parentSecret = 17;
        for (let i = 0; i < 4; i++) {
            a.start(`
                const a = $262.agent;
                if (typeof parentSecret !== 'undefined' || a.start !== undefined ||
                    a.received !== undefined || a.bind !== undefined) throw 1;
                a.receiveBroadcast(function(block, id) {
                    if (id !== -42 || arguments.length !== 2) throw 2;
                    const v = new Int32Array(block);
                    for (let j = 0; j < 100; j++) Atomics.add(v, 0, 1);
                    a.report(Atomics.add(v, 1, 1));
                    a.leaving();
                });`);
        }
        a.broadcast(block, -42);
        for (let j = 0; j < 100; j++) Atomics.add(v, 0, 1);
        const observed = [];
        while (observed.length < 4) {
            const r = a.getReport();
            if (r === null) a.sleep(1);
            else observed.push(r);
        }
        observed.sort().join() === '0,1,2,3' && v[0] === 513 && v[1] === 4 &&
            a.getReport() === null && a.report === undefined && a.bind === undefined;
    "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Both broadcasts share live bytes across growth. A worker acknowledges
/// each before the parent proceeds, and receives exact signed `BigInt` tags.
#[test]
fn repeated_broadcast() {
    let result = test(
        r#"
        const a = $262.agent;
        const block = new SharedArrayBuffer(8, { maxByteLength: 16 });
        const v = new Int32Array(block);
        a.start(`
            const a = $262.agent;
            a.receiveBroadcast(function(first, id) {
                if (id !== -9007199254740993n || !first.growable) throw 1;
                first.grow(16);
                const view = new Int32Array(first);
                view[3] = 27;
                a.receiveBroadcast(function(second, zero) {
                    if (zero !== 0 || second.byteLength !== 16) throw 2;
                    new Int32Array(second)[3] += 2;
                    a.report(view[3]);
                    a.leaving();
                });
            });
        `);
        a.broadcast(block, -9007199254740993n);
        a.broadcast(block);
        let r;
        while ((r = a.getReport()) === null) a.sleep(1);
        r === '29' && v[3] === 29;
    "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A report performs guest string conversion once, preserves exact UTF-16
/// and cannot inject source. Empty messages and an empty queue differ.
#[test]
fn reports_and_clock() {
    let result = test(
        r#"
        const a = $262.agent;
        if (a.getReport() !== null) throw 1;
        a.start(`
            const a = $262.agent;
            let calls = 0;
            const before = a.monotonicNow();
            a.sleep(3);
            if (a.monotonicNow() - before < 3) throw 2;
            a.report('');
            a.report({toString() { calls++; return String.fromCharCode(0xD800,0) + ');throw 3;'; }});
            a.report(calls);
            a.leaving();
        `);
        const read = function () {
            let r;
            while ((r = a.getReport()) === null) a.sleep(1);
            return r;
        };
        read() === '' && read() === '\ud800\u0000);throw 3;' && read() === '1';
    "#,
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Joining catches worker syntax errors, early exit, and exceptions even
/// after leaving. A later request gets a fresh empty queue.
#[test]
fn negative_controls() {
    assert!(matches!(
        test("$262.agent.start('function (');"),
        Err(AgentError::Compilation(_))
    ));
    assert!(matches!(
        test("$262.agent.start('');"),
        Err(AgentError::MissingLeave)
    ));
    assert!(matches!(
        test("$262.agent.start('$262.agent.report(3); $262.agent.leaving(); throw 7;');"),
        Err(AgentError::Execution(ExecutionError::Exception(_)))
    ));
    assert!(matches!(
        test("$262.agent.start('$262.agent.receiveBroadcast(() => { $262.agent.leaving() });');"),
        Err(AgentError::MissingBroadcast)
    ));
    assert_eq!(
        test("$262.agent.getReport() === null;").unwrap(),
        Value::Boolean(true)
    );
}

/// Async callbacks must fulfill. Leaving and reporting early cannot hide a
/// rejection or a promise that never settles.
#[test]
fn async_completion() {
    for body in [
        "await 0; $262.agent.leaving();",
        "$262.agent.leaving(); await 0; throw 7;",
        "$262.agent.leaving(); await new Promise(() => {});",
    ] {
        let source = format!(
            "$262.agent.start(`$262.agent.receiveBroadcast(async () => {{ {body} }});`);
             $262.agent.broadcast(new SharedArrayBuffer(0)); true;"
        );
        let result = test(&source);
        if body.contains("throw") {
            assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
        } else if body.contains("Promise") {
            assert!(
                matches!(result, Err(AgentError::MissingCompletion)),
                "{result:?}"
            );
        } else {
            assert_eq!(result.unwrap(), Value::Boolean(true));
        }
    }
}

/// The host refuses excess work, malformed source, and wrong buffer brands
/// outside guest exception handling.
#[test]
fn bounded_services() {
    for source in [
        "$262.agent.start('x'.repeat(65537))",
        "$262.agent.start(`$262.agent.report('x'.repeat(257)); $262.agent.leaving()`)",
        "$262.agent.broadcast(new SharedArrayBuffer(65537))",
    ] {
        let result = test(&format!("try {{ {source} }} catch (e) {{ }}"));
        assert!(matches!(result, Err(AgentError::Limit)), "{result:?}");
    }
    assert!(matches!(
        test(r"$262.agent.start('\ud800')"),
        Err(AgentError::InvalidSource)
    ));
    assert!(matches!(
        test("$262.agent.broadcast(new ArrayBuffer(8))"),
        Err(AgentError::Protocol)
    ));
}

/// The original Atomics helper can opt into host timers. Equal delays use
/// FIFO order, each callback runs once, and jobs drain between callbacks.
#[test]
fn scheduled_jobs() {
    let policy = Policy::default();
    let outcome = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |services, realm, _| {
            let execute = |source: &str| {
                let code =
                    run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
                services.execute(realm, &code).unwrap()
            };
            execute(
                "
            let events = '';
            setTimeout(() => {
                events += 'a';
                Promise.resolve().then(() => events += 'b');
                setTimeout(() => events += 'd', 0);
            }, 0);
            setTimeout(() => events += 'c', 0);
            Promise.resolve().then(() => events += 'j');
            let fired = false;
            const start = $262.agent.monotonicNow();
            setTimeout(() => fired = $262.agent.monotonicNow() >= start + 3, 3);
        ",
            );
            services.drain(realm).unwrap();
            services.drain(realm).unwrap();
            execute("events === 'jabcd' && fired")
        },
    );
    assert_eq!(outcome.unwrap(), Value::Boolean(true));
    assert!(matches!(
        test("setTimeout(() => { throw new TypeError() }, 0);"),
        Err(AgentError::Execution(ExecutionError::Exception(_)))
    ));
    assert!(matches!(
        test("for(let i = 0; i < 129; ++i) setTimeout(() => {}, 0);"),
        Err(AgentError::Limit)
    ));
}

/// A rejected promise from another realm cannot hide behind an instanceof
/// check or a replaced then property.
#[test]
fn foreign_promise_rejection() {
    let result = test(
        r#"
        $262.agent.start(`$262.agent.receiveBroadcast(() => {
            const p = $262.createRealm().global.Promise.reject(42);
            p.then = function() { throw 99; };
            $262.agent.leaving();
            return p;
        })`);
        $262.agent.broadcast(new SharedArrayBuffer(8));
    "#,
    );
    assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
}

/// A parent in a suspended service cannot outlive its deadline. Dropping
/// its pending work also stops and joins workers waiting for a broadcast.
#[test]
fn suspended_agent_deadline() {
    let policy = Policy::default();
    let source = "
        $262.agent.start('$262.agent.receiveBroadcast(() => $262.agent.leaving())');
        try { $262.agent.sleep(10000) } catch (error) {}";
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let result = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_millis(300)),
        |services, realm, _| services.execute(realm, &code),
    );
    assert!(matches!(result, Err(AgentError::Timeout)), "{result:?}");
    assert_eq!(
        test("$262.agent.getReport() === null").unwrap(),
        Value::Boolean(true)
    );
}

/// Altering a promise's prototype does not remove its internal brand.
#[test]
fn hidden_pending_promise() {
    let result = test(
        r#"
        $262.agent.start(`$262.agent.receiveBroadcast(() => {
            const p = new Promise(() => {});
            Object.setPrototypeOf(p, null);
            $262.agent.leaving();
            return p;
        })`);
        $262.agent.broadcast(new SharedArrayBuffer(8));
    "#,
    );
    assert!(matches!(result, Err(AgentError::MissingCompletion)));
}

/// A real worker receives notifications through the common monitor.
/// Sending before it enqueues cannot manufacture an "ok" completion.
#[test]
fn synchronous_notification() {
    let result = test(
        r"
        const a = $262.agent;
        const block = new SharedArrayBuffer(8);
        const words = new Int32Array(block);
        if (Atomics.notify(words, 0) !== 0) throw 1;
        a.start(`$262.agent.receiveBroadcast(block => {
            const view = new Int32Array(block);
            $262.agent.report(Atomics.wait(view, 0, 0));
            $262.agent.leaving();
        })`);
        a.broadcast(block);
        let count;
        while ((count = Atomics.notify(words, 0)) === 0) a.sleep(1);
        let message;
        while ((message = a.getReport()) === null) a.sleep(1);
        count === 1 && message === 'ok' && Atomics.notify(words, 0) === 0;
    ",
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// An async waiter in a child can wake from a different-width view.
/// Only the matching byte offset consumes the pending waiter.
#[test]
fn asynchronous_notification() {
    let result = test(
        r"
        const a = $262.agent;
        const block = new SharedArrayBuffer(16);
        const words = new Int32Array(block);
        a.start(`$262.agent.receiveBroadcast(async block => {
            const wait = Atomics.waitAsync(new BigInt64Array(block), 1, 0n);
            $262.agent.report(wait.async);
            $262.agent.report(await wait.value);
            $262.agent.leaving();
        })`);
        a.broadcast(block);
        let message;
        while ((message = a.getReport()) === null) a.sleep(1);
        if (message !== 'true') throw 1;
        if (Atomics.notify(words, 1) !== 0) throw 2;
        if (Atomics.notify(words, 2) !== 1) throw 3;
        while ((message = a.getReport()) === null) a.sleep(1);
        message === 'ok' && Atomics.notify(words, 2) === 0;
    ",
    );
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Bound the requesting native stack while it installs a worker, suspends
/// hundreds of guest frames and dispatches a callback through the job loop.
#[test]
fn bounded_request_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let result = test(
                r"
                function descend(n) {
                    if (n > 0) return 1 + descend(n - 1);
                    $262.agent.sleep(1);
                    return 5;
                }
                $262.agent.start('$262.agent.report(2); $262.agent.leaving()');
                setTimeout(() => {
                    if (descend(300) !== 305) throw 1;
                }, 0);
                let r;
                while ((r = $262.agent.getReport()) === null) $262.agent.sleep(1);
                r === '2' && descend(200) === 205;
            ",
            );
            assert_eq!(result.unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A worker can return a promise directly without a broadcast. Reporting
/// and leaving before a later failure or stall cannot suppress it.
#[test]
fn worker_script_completion() {
    let result = |end| {
        test(&format!(
            "$262.agent.start(`(async () => {{
            await 0;
            $262.agent.report(9);
            $262.agent.leaving();
            {end};
        }})()`);
        let msg;
        while ((msg = $262.agent.getReport()) === null) $262.agent.sleep(1);
        msg === '9';"
        ))
    };
    assert_eq!(result("return 1").unwrap(), Value::Boolean(true));
    assert!(matches!(result("throw 2"), Err(AgentError::Rejected)));
    assert!(matches!(
        result("return new Promise(() => {})"),
        Err(AgentError::MissingCompletion)
    ));
}

/// A worker cannot mask a detached rejection by leaving with a primitive
/// result. Jobs that handle the rejection before termination still count.
#[test]
fn detached_worker_scripts() {
    let worker = |source: &str| {
        test(&format!(
            "$262.agent.start(`{source}; $262.agent.leaving();`); true;"
        ))
    };
    for source in [
        "Promise.reject(7)",
        "Promise.resolve().then(() => { throw 8 })",
        "Promise.reject(8).then(() => 8)",
        "void (async () => { await 0; throw 9 })()",
        "let p = $262.createRealm().global.Promise.reject(9); Object.setPrototypeOf(p, null)",
    ] {
        assert!(matches!(
            worker(source),
            Err(AgentError::UnhandledRejection)
        ));
    }
    for source in [
        "Promise.reject(7).catch(() => {})",
        "let p = Promise.reject(8); Promise.resolve().then(() => { p.catch(() => {}) })",
        "let p = $262.createRealm().global.Promise.reject(9); p.catch(() => {})",
    ] {
        assert_eq!(worker(source).unwrap(), Value::Boolean(true));
    }
}

/// Async callback fulfillment alone cannot hide a failing job after
/// the last report, even if the parent already threw an expected error.
#[test]
fn detached_after_report() {
    let result = test(
        r"
        const a = $262.agent;
        a.start(`$262.agent.receiveBroadcast(async () => {
            await 0;
            $262.agent.report(11);
            $262.agent.leaving();
            Promise.resolve().then(() => { throw 12 });
        })`);
        a.broadcast(new SharedArrayBuffer(0));
        let report;
        while ((report = a.getReport()) === null) a.sleep(1);
        if (report === '11') throw new TypeError();
        ",
    );
    assert!(matches!(result, Err(AgentError::UnhandledRejection)));
}

/// A worker's successful completion signal cannot complete the parent.
/// Leaving before a failed signal or duplicate cannot hide either error.
#[test]
fn worker_signals_stay_local() {
    let policy = Policy::default();
    let source = r"
        $262.agent.start(
            `print('Test262:AsyncTestComplete'); $262.agent.report(7); $262.agent.leaving();`
        );
        let msg;
        while ((msg = $262.agent.getReport()) === null) $262.agent.sleep(1);
        msg === '7';
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let signal = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |host, realm, _| {
            assert_eq!(host.execute(realm, &program).unwrap(), Value::Boolean(true));
            host.drain(realm).unwrap();
            host.signal()
        },
    )
    .unwrap();
    assert!(matches!(signal, Signal::Pending));

    for final_signal in ["Test262:AsyncTestComplete", "Test262:AsyncTestFailure:late"] {
        let source = format!(
            "$262.agent.start(`
                 print('Test262:AsyncTestComplete');
                 $262.agent.leaving();
                 Promise.resolve().then(() => print('{final_signal}'));
             `);
             print('Test262:AsyncTestComplete');"
        );
        let result = test(&source);
        assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
    }
}

/// Overlapping requests can register waiters at the same offset. A notification
/// and detached failure in one must leave the other's waiter and bytes intact.
#[test]
fn overlapping_requests_keep_waiters_and_faults_separate() {
    let policy = Policy::default();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let begin = script(
        r"
        const a = $262.agent;
        const block = new SharedArrayBuffer(8);
        const words = new Int32Array(block);
        function read() {
            let message;
            while ((message = a.getReport()) === null) a.sleep(1);
            return message;
        }
        a.start(`$262.agent.receiveBroadcast(async block => {
            const view = new Int32Array(block);
            const pending = Atomics.waitAsync(view, 0, 0);
            $262.agent.report(pending.async);
            if (await pending.value !== 'ok') throw 1;
            const mark = Atomics.add(view, 1, 1);
            $262.agent.report(mark);
            $262.agent.leaving();
            if (mark === 72) Promise.resolve().then(() => { throw 2; });
        });`);
        a.broadcast(block);
        read() === 'true';
        ",
    );
    let fail = script("Atomics.store(words, 1, 72); Atomics.notify(words, 0);");
    let finish = script(
        "a.getReport() === null && Atomics.load(words, 1) === 0 &&
         Atomics.notify(words, 0) === 1 && read() === '0' && Atomics.load(words, 1) === 1;",
    );
    let ready = Value::Boolean(true);
    let timeout = Duration::from_secs(5);
    let (failed, answer) = with_agents(
        &policy,
        AGENTS,
        Deadline::new(timeout),
        |services, realm, _| {
            assert_eq!(services.execute(realm, &begin).unwrap(), ready);
            // Both workers have registered before either can receive a notification.
            let failed = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        with_agents(
                            &policy,
                            AGENTS,
                            Deadline::new(timeout),
                            |other, second, _| {
                                assert_eq!(other.execute(second, &begin).unwrap(), ready);
                                other.execute(second, &fail)
                            },
                        )
                    })
                    .join()
                    .unwrap()
            });
            (failed, services.execute(realm, &finish))
        },
    )
    .unwrap();
    assert!(
        matches!(failed, Err(AgentError::UnhandledRejection)),
        "{failed:?}"
    );
    assert_eq!(answer.unwrap(), ready);
}

/// Unlimited fuel must not prevent the host from interrupting a loop
/// or a detached job. Later requests share only the pristine template.
#[test]
fn request_deadlines() {
    let policy = conformance_policy();
    let options = CompileOptions::default();
    let template = run(Pristine::new(&Services::default(), &policy)).unwrap();
    let expired = Services::new(Deadline::new(Duration::ZERO));
    assert!(matches!(
        run(compile(&expired, "function", options, &policy)),
        Err(CompileError::Fault(Fault::Cancelled))
    ));
    for source in [
        "try { for (;;) {} } catch (e) { 42; }",
        "Promise.resolve().then(() => { for (;;) {} });",
    ] {
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let services = Services::new(Deadline::new(Duration::from_millis(100)));
        let realm = Realm::from_template(&services, &policy, &template);
        let result = services
            .execute(&realm, &code)
            .and_then(|_| services.drain(&realm));
        assert!(matches!(
            result,
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        assert!(services.deadline().expired());
    }
    let services = Services::default();
    let realm = Realm::from_template(&services, &policy, &template);
    let code = run(compile(&services, "6 * 7", options, &policy)).unwrap();
    assert_eq!(
        services.execute(&realm, &code).unwrap(),
        Value::Number(42.0)
    );
    assert_eq!(services.deadline().remaining(), None);
}

/// Resetting a shell timer restores the original deadline, if any.
#[test]
fn guest_timers() {
    let policy = conformance_policy();
    let options = CompileOptions::default();
    for timeout in [None, Some(Duration::from_secs(60))] {
        let services = Services::new(timeout.map_or_else(Deadline::default, Deadline::new));
        let realm = Realm::new(&services, &policy);
        run(services.install_shell(&realm, ShellGrant::Timeout)).unwrap();
        let eval = |source| {
            let code = run(compile(&services, source, options, &policy)).unwrap();
            services.execute(&realm, &code).unwrap()
        };
        assert_eq!(
            eval("$guestTimeout(120); $guestTimeout()"),
            Value::Number(120.0)
        );
        let remaining = services.deadline().remaining().unwrap();
        assert!(remaining <= timeout.unwrap_or(Duration::from_secs(120)));
        assert_eq!(
            eval("$guestTimeout(-1); $guestTimeout()"),
            Value::Number(-1.0)
        );
        assert_eq!(services.deadline().remaining().is_some(), timeout.is_some());
    }
}

/// A deadline that expires before realm setup is still an agent timeout.
#[test]
fn expired_agent_setup() {
    let result = with_agents(
        &conformance_policy(),
        AgentGrant::BlockingOnly,
        Deadline::new(Duration::ZERO),
        |_, _, _| (),
    );
    assert!(matches!(result, Err(AgentError::Timeout)), "{result:?}");
}

/// A suspended agent cannot outlive its request or supply a guest error
/// to an awaiting negative test.
#[test]
fn blocked_agent_deadline() {
    let policy = conformance_policy();
    let code = run(compile(
        &Local,
        "Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let deadline = Deadline::new(Duration::from_millis(100));
    let result = with_agents(
        &policy,
        AgentGrant::BlockingOnly,
        deadline,
        |services, realm, _| services.execute(realm, &code),
    );
    assert!(matches!(result, Err(AgentError::Timeout)));
    assert!(deadline.expired());
}
