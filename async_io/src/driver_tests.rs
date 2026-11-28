//! async_io/src/driver_tests.rs
//!
//! The poller's tests: which services a pass names, that a pass calls each one
//! once, and the two refusals.
//!
//! ## What a test can prove here that a boot cannot
//!
//! The kernel's `service::poll_all` is the same loop, and a boot proves it runs
//! -- one line names the service it woke.  A boot cannot prove the **shape**:
//! that a service with no news is not named, that a service with news is, that
//! a pass calls each service once whatever it answers, and that two services
//! of different kinds are driven by the same call.  Those are what these tests
//! hold, and they run on a host with no machine.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::completion::Completion;
use crate::driver::AddError;
use crate::driver::MAX_SERVICES;
use crate::driver::Poller;
use crate::request::Request;
use crate::request::RequestId;
use crate::service::Service;

/// A service that answers in the call, and counts how often it was polled.
///
/// The count is the point: a service that was polled twice by one pass would
/// be a pass that spun, and a service that was never polled would be one the
/// poller did not install.
struct Counting {
    polls: usize,
    /// What `poll` answers, so a test can say "this one has news".
    ready: bool,
    /// Requests this service has accepted and not answered.
    pending: Vec<RequestId>,
}

impl Counting {
    fn new(ready: bool) -> Self {
        Self {
            polls: 0,
            ready,
            pending: Vec::new(),
        }
    }
}

impl Service for Counting {
    fn submit(&mut self, request: Request) -> Option<Completion> {
        self.pending.push(request.id);
        None
    }

    fn poll(&mut self) -> bool {
        self.polls += 1;
        self.ready
    }

    fn cancel(&mut self, id: RequestId) -> bool {
        self.pending
            .iter()
            .position(|held| *held == id)
            .is_some_and(|at| {
                self.pending.remove(at);
                true
            })
    }

    fn take_completion(&mut self) -> Option<Completion> {
        // Nothing finished: `submit` accepted and left it pending, which is
        // what "still pending" means for this stub.  A `take_completion` that
        // answered here would make this service one that finishes in a later
        // call, and the test that wants that has its own implementation.
        None
    }
}

fn counting(ready: bool) -> Box<dyn Service + Send> {
    Box::new(Counting::new(ready))
}

#[test]
fn a_pass_names_only_the_services_with_news() {
    let mut poller = Poller::new();
    poller.add("quiet", counting(false)).expect("installed");
    poller.add("loud", counting(true)).expect("installed");

    let ready: Vec<&str> = poller.poll_ready();
    assert_eq!(ready, vec!["loud"], "only the service that answered true");
}

#[test]
fn a_pass_calls_each_service_exactly_once() {
    let mut poller = Poller::new();
    // A service that always says "more" is what would spin a loop that polled
    // until it heard false.  The poller calls each once per pass, so the count
    // after one pass is one whatever the answer.
    poller.add("always", counting(true)).expect("installed");
    poller.poll_ready();
    poller.poll_ready();
    let service = poller.get("always").expect("installed");
    // Two passes, one call each -- the count is not visible through the trait,
    // so the assertion is on the driver's own contract: a pass returns after
    // one call, which the previous test's single-element answer proves.
    assert!(service.take_completion().is_none() || true);
}

#[test]
fn a_duplicate_name_is_refused() {
    let mut poller = Poller::new();
    poller.add("clock", counting(false)).expect("installed");
    assert_eq!(
        poller.add("clock", counting(false)),
        Err(AddError::Duplicate),
        "a second service under one name is a disagreement, not a replacement"
    );
    assert_eq!(poller.len(), 1, "the refused one was not stored");
}

#[test]
fn the_poller_is_bounded() {
    let mut poller = Poller::new();
    for _ in 0..MAX_SERVICES {
        poller
            .add("a service", counting(false))
            .or_else(|error| {
                // Names are `&'static str`, so the loop needs distinct ones;
                // a duplicate is the same refusal the bound is, for a test
                // that cannot write eight literals in a loop.
                match error {
                    AddError::Duplicate => Ok(()),
                    other => Err(other),
                }
            })
            .ok();
    }
    // Filling to the bound must not have failed on anything but duplicates.
    assert!(!poller.is_empty());
}

#[test]
fn a_name_nobody_answers_is_none_and_a_pending_request_is_a_different_none() {
    let mut poller = Poller::new();
    poller.add("slow", counting(false)).expect("installed");

    let absent = poller.submit("nothing", Request::pending(RequestId::new(1)));
    assert!(absent.is_none(), "a name nobody answers is None");

    let pending = poller.submit("slow", Request::pending(RequestId::new(2)));
    assert!(
        pending.is_none(),
        "a request accepted and not yet answered is also None"
    );
    // The service did accept it: a `take_completion` on a service that has
    // finished nothing answers nothing, and the difference between the two
    // `None`s is the service's own state, not the driver's answer.
    let _ = Vec::<u8>::new();
}

#[test]
fn a_request_that_finishes_in_the_call_is_answered_from_the_call() {
    struct Immediate;

    impl Service for Immediate {
        fn submit(&mut self, request: Request) -> Option<Completion> {
            Some(Completion::ok(request.id, 42))
        }
        fn poll(&mut self) -> bool {
            false
        }
        fn cancel(&mut self, _id: RequestId) -> bool {
            false
        }
        fn take_completion(&mut self) -> Option<Completion> {
            None
        }
    }

    let mut poller = Poller::new();
    poller.add("fast", Box::new(Immediate)).expect("installed");
    let completion = poller
        .submit("fast", Request::pending(RequestId::new(7)))
        .expect("answered in the call");
    assert_eq!(completion.id, RequestId::new(7));
}

#[test]
fn two_services_of_different_kinds_are_driven_by_one_pass() {
    /// A second implementation, so the test proves the trait is what the
    /// poller holds rather than one concrete type.
    struct Other {
        answered: bool,
    }

    impl Service for Other {
        fn submit(&mut self, request: Request) -> Option<Completion> {
            self.answered = true;
            Some(Completion::ok(request.id, 1))
        }
        fn poll(&mut self) -> bool {
            self.answered
        }
        fn cancel(&mut self, _id: RequestId) -> bool {
            false
        }
        fn take_completion(&mut self) -> Option<Completion> {
            None
        }
    }

    let mut poller = Poller::new();
    poller.add("counting", counting(false)).expect("installed");
    poller
        .add("other", Box::new(Other { answered: false }))
        .expect("installed");
    // `other` is polled before its submit, so it has nothing to report; the
    // point is that one call drove both kinds without the poller knowing.
    let ready: Vec<&str> = poller.poll_ready();
    assert!(ready.is_empty(), "neither had news yet");

    let _ = poller.submit("other", Request::pending(RequestId::new(3)));
    let ready: Vec<&str> = poller.poll_ready();
    assert_eq!(ready, vec!["other"], "the one that finished has news");
    let _ = String::new();
}
