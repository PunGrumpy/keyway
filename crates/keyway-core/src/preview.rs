use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crate::config::Host;
use crate::ssh::{self, Preview, ResolveError, SSH, TIMEOUT};

#[derive(Debug)]
pub struct Previews {
    requests: Sender<Host>,
    replies: Receiver<Reply>,
    slots: HashMap<Host, Slot>,
    shown: Option<Host>,
}

#[derive(Debug)]
pub enum Slot {
    Waiting,
    Ready(Preview),
    Failed(ResolveError),
}

/// The other end of [`Previews`]: it takes the requests and sends the replies. [`Previews::spawn`]
/// runs one on a thread; a test holds one and answers late, out of order or with an error.
#[derive(Debug)]
pub struct Worker {
    inbox: Receiver<Host>,
    outbox: Sender<Reply>,
}

#[derive(Debug)]
pub enum Reply {
    Resolved(Host, Result<Preview, ResolveError>),
    Superseded(Host),
}

impl Previews {
    /// Start the worker. Fails only if the OS refuses a thread.
    pub fn spawn() -> io::Result<Previews> {
        Previews::start(OsString::from(SSH), TIMEOUT)
    }

    fn start(program: OsString, timeout: Duration) -> io::Result<Previews> {
        let (previews, worker) = Previews::with_worker();
        thread::Builder::new()
            .name("ssh-G".to_owned())
            .spawn(move || serve(&worker, &program, timeout))?;
        Ok(previews)
    }

    /// Previews that nothing answers until the caller does, through the [`Worker`].
    pub fn with_worker() -> (Previews, Worker) {
        let (requests, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        let previews = Previews {
            requests,
            replies,
            slots: HashMap::new(),
            shown: None,
        };
        (previews, Worker { inbox, outbox })
    }

    /// The slot for `host`, asking the worker first if it has none. Call it once per frame for
    /// the selected host; it never blocks.
    pub fn fetch(&mut self, host: &Host) -> &Slot {
        self.changed();
        if self.shown.as_ref() != Some(host) {
            if let Some(Slot::Failed(error)) = self.slots.get(host)
                && error.is_transient()
            {
                self.slots.remove(host);
            }
            self.shown = Some(host.clone());
        }
        let requests = &self.requests;
        self.slots
            .entry(host.clone())
            .or_insert_with(|| match requests.send(host.clone()) {
                Ok(()) => Slot::Waiting,
                Err(_) => Slot::Failed(ResolveError::Spawn(io::Error::other(
                    "the preview worker stopped",
                ))),
            })
    }

    pub fn prefetch(&mut self, host: &Host) {
        self.fetch(host);
    }

    /// True while a reply is still to come: each waiting slot has one request out. It reads no
    /// reply, so one that lands after a frame is left for [`Previews::changed`].
    pub fn busy(&self) -> bool {
        self.slots
            .values()
            .any(|slot| matches!(slot, Slot::Waiting))
    }

    /// Reads the replies that arrived since the last fetch; true if there was one, so the frame
    /// on screen is out of date.
    pub fn changed(&mut self) -> bool {
        let mut read = false;
        while let Ok(reply) = self.replies.try_recv() {
            read = true;
            match reply {
                Reply::Resolved(host, Ok(preview)) => self.slots.insert(host, Slot::Ready(preview)),
                Reply::Resolved(host, Err(error)) => self.slots.insert(host, Slot::Failed(error)),
                Reply::Superseded(host) => self.slots.remove(&host),
            };
        }
        read
    }
}

impl Worker {
    /// A request that is already waiting.
    pub fn next(&self) -> Option<Host> {
        self.inbox.try_recv().ok()
    }

    /// False once the picker is gone.
    pub fn send(&self, reply: Reply) -> bool {
        self.outbox.send(reply).is_ok()
    }
}

fn serve(worker: &Worker, program: &OsStr, timeout: Duration) {
    while let Ok(mut host) = worker.inbox.recv() {
        while let Some(newer) = worker.next() {
            if !worker.send(Reply::Superseded(host)) {
                return;
            }
            host = newer;
        }
        let result = ssh::resolve_with(program, &host, timeout);
        if !worker.send(Reply::Resolved(host, result)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use super::*;

    fn fake(name: &str) -> OsString {
        let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/bin")
            .join(name);
        path.into_os_string()
    }

    fn host(name: &str) -> Host {
        Host::literal(name).unwrap()
    }

    const PATIENT: Duration = Duration::from_secs(30);

    fn kind(slot: &Slot) -> &'static str {
        match slot {
            Slot::Waiting => "waiting",
            Slot::Ready(_) => "ready",
            Slot::Failed(ResolveError::Timeout) => "timeout",
            Slot::Failed(ResolveError::Ssh { .. }) => "ssh",
            Slot::Failed(ResolveError::Spawn(_)) => "spawn",
        }
    }

    fn settled(previews: &mut Previews, host: &Host) -> &'static str {
        let give_up = Instant::now() + Duration::from_secs(60);
        loop {
            let seen = kind(previews.fetch(host));
            if seen != "waiting" || Instant::now() > give_up {
                return seen;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn every_request_gets_one_reply() {
        let (requests, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        for name in ["a", "b", "c"] {
            requests.send(host(name)).unwrap();
        }
        drop(requests);
        serve(&Worker { inbox, outbox }, &fake("ssh-ok"), PATIENT);
        let replies: Vec<Reply> = replies.try_iter().collect();
        let [
            Reply::Superseded(a),
            Reply::Superseded(b),
            Reply::Resolved(c, Ok(preview)),
        ] = replies.as_slice()
        else {
            panic!("unexpected replies: {replies:?}");
        };
        assert_eq!((a.as_str(), b.as_str(), c.as_str()), ("a", "b", "c"));
        assert_eq!(preview.lines().count(), 4);

        let mut previews = Previews::start(fake("ssh-ok"), PATIENT).unwrap();
        for name in ["a", "b"] {
            previews.fetch(&host(name));
        }
        assert_eq!(settled(&mut previews, &host("c")), "ready");
        assert!(!previews.busy());
    }

    #[test]
    fn ssh_errors_are_cached_and_timeouts_retried_on_arrival() {
        let (a, b) = (host("a"), host("b"));
        let mut previews = Previews::start(fake("ssh-bad-config"), PATIENT).unwrap();
        assert_eq!(settled(&mut previews, &a), "ssh");
        assert_eq!(settled(&mut previews, &b), "ssh");
        assert_eq!(
            kind(previews.fetch(&a)),
            "ssh",
            "an ssh error is kept, not asked again"
        );
        assert!(!previews.busy());

        let mut previews = Previews::start(fake("ssh-hang"), Duration::from_millis(50)).unwrap();
        assert_eq!(settled(&mut previews, &a), "timeout");
        assert_eq!(
            kind(previews.fetch(&a)),
            "timeout",
            "unchanged while the cursor stays"
        );
        assert!(!previews.busy());
        assert_eq!(settled(&mut previews, &b), "timeout");
        assert_eq!(
            kind(previews.fetch(&a)),
            "waiting",
            "asked again when the cursor returns"
        );
        assert!(previews.busy());
        assert_eq!(settled(&mut previews, &a), "timeout");
    }

    #[test]
    fn a_missing_program_fails_the_slot_once() {
        let mut previews = Previews::start(OsString::from("/nonexistent/ssh"), PATIENT).unwrap();
        let a = host("a");
        assert_eq!(settled(&mut previews, &a), "spawn");
        assert_eq!(kind(previews.fetch(&a)), "spawn");
    }

    #[test]
    fn a_reply_clears_busy_once_read_without_another_fetch() {
        let mut previews = Previews::start(fake("ssh-ok"), PATIENT).unwrap();
        let a = host("a");
        assert_eq!(kind(previews.fetch(&a)), "waiting");
        let give_up = Instant::now() + Duration::from_secs(60);
        while !previews.changed() && Instant::now() < give_up {
            assert!(previews.busy(), "busy until the reply is read");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!previews.busy());
        assert_eq!(kind(previews.fetch(&a)), "ready");
    }

    #[test]
    fn a_reply_after_the_frame_keeps_busy_until_changed_reads_it() {
        let (mut previews, worker) = Previews::with_worker();
        let a = host("a");
        assert_eq!(kind(previews.fetch(&a)), "waiting");
        assert!(!previews.changed(), "nothing arrived yet");
        let error = ResolveError::Spawn(io::Error::other("gone"));
        assert!(worker.send(Reply::Resolved(a.clone(), Err(error))));
        assert!(previews.busy(), "the reply is not lost before it is read");
        assert!(previews.changed(), "the frame on screen still says waiting");
        assert!(!previews.busy());
        assert!(!previews.changed(), "each reply counts once");
        assert_eq!(kind(previews.fetch(&a)), "spawn");
    }

    #[test]
    fn a_superseded_reply_is_a_change() {
        let (mut previews, worker) = Previews::with_worker();
        let a = host("a");
        previews.fetch(&a);
        assert!(worker.send(Reply::Superseded(a.clone())));
        assert!(previews.changed(), "the next frame asks for the host again");
        assert!(!previews.busy());
        assert_eq!(kind(previews.fetch(&a)), "waiting");
        assert!(previews.busy());
    }
}
