use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;

use crate::config::{Host, printable};

pub(crate) const SSH: &str = "ssh";

/// The shortest and longest wait between two checks that ssh exited.
const POLL_MIN: Duration = Duration::from_millis(1);
const POLL_MAX: Duration = Duration::from_millis(8);

/// How long a pipe may stay open after the group is killed, for a holder outside the group.
const GRACE: Duration = Duration::from_millis(100);

/// The most that is read from one pipe. `ssh -G` prints a few KiB; past this the pipe is closed, so
/// a program that never stops printing fills no memory.
const OUTPUT_MAX: u64 = 1024 * 1024;

/// What `ssh -G` prints on stderr on every call (`RequestTTY`), whatever the exit status.
const TTY_NOTICE: &str = "Pseudo-terminal will not be allocated";

pub(crate) const TIMEOUT: Duration = Duration::from_secs(2);

const KEYS: [&str; 5] = ["user", "hostname", "port", "remotecommand", "proxyjump"];

/// Where `ssh -G` says a host resolves: the shown keys in ssh's output order (user, hostname,
/// port, remotecommand, proxyjump). A key ssh does not print is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview(Vec<(&'static str, String)>);

/// Where a host goes, in the pieces of `user@hostname:port via jump runs cmd` so that the UI can
/// style the joining words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route<'a> {
    pub user: Option<&'a str>,
    pub hostname: &'a str,
    pub port: Option<&'a str>,
    pub via: Option<&'a str>,
    pub runs: Option<&'a str>,
}

impl Route<'_> {
    pub fn target(&self) -> String {
        let user = self.user.map(|user| format!("{user}@"));
        let port = self.port.map(|port| format!(":{port}"));
        format!(
            "{}{}{}",
            user.unwrap_or_default(),
            self.hostname,
            port.unwrap_or_default()
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("cannot run ssh -G: {0}")]
    Spawn(#[source] io::Error),
    /// No exit within [`TIMEOUT`]; ssh and its process group were killed.
    #[error("ssh -G gave no answer within {} s", TIMEOUT.as_secs())]
    Timeout,
    /// `ssh -G` exited non-zero (`code` is `None` if a signal killed it). `stderr` is what it
    /// said. One bad option anywhere in the config fails every host this way.
    #[error("{}", exit_message(.code, .stderr))]
    Ssh { code: Option<i32>, stderr: String },
}

impl ResolveError {
    pub fn is_transient(&self) -> bool {
        matches!(self, ResolveError::Timeout)
    }

    pub fn headline(&self) -> String {
        let said = match self {
            ResolveError::Ssh { stderr, .. } => {
                first_line(stderr).map(|line| format!("ssh -G failed: {line}"))
            }
            ResolveError::Spawn(_) | ResolveError::Timeout => None,
        };
        let text = said.unwrap_or_else(|| self.to_string());
        first_line(&text)
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    }

    /// Whether ssh said which config line it rejects, as in `<path>: line 12: Bad
    /// configuration option: foo`.
    pub fn names_a_line(&self) -> bool {
        let ResolveError::Ssh { stderr, .. } = self else {
            return false;
        };
        let words: Vec<&str> = stderr.split_whitespace().collect();
        words
            .windows(2)
            .any(|pair| pair[0] == "line" && pair[1].trim_end_matches(':').parse::<u32>().is_ok())
    }
}

fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

impl Preview {
    pub fn parse(stdout: &str) -> Preview {
        parse_g(stdout)
    }

    pub fn lines(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(key, value)| (*key, value.as_str()))
    }

    pub fn route(&self) -> Option<Route<'_>> {
        let get = |key: &str| {
            self.lines()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty())
        };
        Some(Route {
            user: get("user"),
            hostname: get("hostname")?,
            port: get("port"),
            via: get("proxyjump"),
            runs: get("remotecommand"),
        })
    }
}

fn exit_message(code: &Option<i32>, stderr: &str) -> String {
    match code {
        _ if !stderr.is_empty() => stderr.to_owned(),
        Some(code) => format!("ssh -G exited with {code}"),
        None => "ssh -G was killed by a signal".to_owned(),
    }
}

/// The argv of the connection: `ssh -- <host>`.
pub fn command(host: &Host) -> [&str; 3] {
    [SSH, "--", host.as_str()]
}

/// The `ssh` that a connection would run, found on `PATH` before anything is done in its name.
#[derive(Debug)]
pub struct Ssh(PathBuf);

impl Ssh {
    /// The first executable `ssh` in `PATH`, searched as `execvp` does: an empty entry is the
    /// current directory, and an unset `PATH` is `/usr/bin:/bin`. None is `NotFound`, with the
    /// same message exec gives.
    pub fn find() -> io::Result<Ssh> {
        find_in(env::var_os("PATH").as_deref())
    }

    /// Replace this process with `ssh -- <host>`. Returns only if exec failed.
    ///
    /// The caller restores the terminal first: exec runs no destructors, so raw mode and the
    /// alternate screen would pass straight to ssh.
    pub fn exec(&self, host: &Host) -> io::Error {
        let [program, dashes, name] = command(host);
        Command::new(&self.0)
            .arg0(program)
            .args([dashes, name])
            .exec()
    }
}

fn find_in(path: Option<&OsStr>) -> io::Result<Ssh> {
    let path = path.unwrap_or(OsStr::new("/usr/bin:/bin"));
    env::split_paths(path)
        .map(|dir| {
            if dir.as_os_str().is_empty() {
                Path::new(".").join(SSH)
            } else {
                dir.join(SSH)
            }
        })
        .find(|candidate| is_executable(candidate))
        .map(Ssh)
        .ok_or_else(|| io::Error::from(Errno::ENOENT))
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

pub fn resolve(host: &Host) -> Result<Preview, ResolveError> {
    resolve_with(OsStr::new(SSH), host, TIMEOUT)
}

pub(crate) fn resolve_with(
    program: &OsStr,
    host: &Host,
    timeout: Duration,
) -> Result<Preview, ResolveError> {
    let mut command = Command::new(program);
    command.args(["-G", "--"]).arg(host.as_str());
    let Finished {
        status,
        stdout,
        stderr,
    } = run(command, timeout).map_err(|error| match error {
        RunError::Spawn(error) => ResolveError::Spawn(error),
        RunError::Timeout => ResolveError::Timeout,
    })?;
    if status.success() {
        return Ok(parse_g(&stdout));
    }
    let said: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(TTY_NOTICE))
        .map(printable)
        .collect();
    Err(ResolveError::Ssh {
        code: status.code(),
        stderr: said.join("\n"),
    })
}

/// The first line `ssh -V` prints.
pub fn version() -> io::Result<String> {
    version_with(OsStr::new(SSH), TIMEOUT)
}

pub(crate) fn version_with(program: &OsStr, timeout: Duration) -> io::Result<String> {
    let mut command = Command::new(program);
    command.arg("-V");
    let finished = run(command, timeout).map_err(|error| match error {
        RunError::Spawn(error) => error,
        RunError::Timeout => io::Error::new(
            io::ErrorKind::TimedOut,
            format!("no answer within {} s", TIMEOUT.as_secs()),
        ),
    })?;
    if !finished.status.success() {
        return Err(io::Error::other(match finished.status.code() {
            Some(code) => format!("exited with {code}"),
            None => "was killed by a signal".to_owned(),
        }));
    }
    version_line(&finished.stderr, &finished.stdout)
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("printed nothing"))
}

/// OpenSSH prints its version on stderr; a wrapper that prints it on stdout is read too.
fn version_line<'a>(stderr: &'a str, stdout: &'a str) -> Option<&'a str> {
    first_line(stderr).or_else(|| first_line(stdout))
}

struct Finished {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

enum RunError {
    Spawn(io::Error),
    Timeout,
}

fn run(mut command: Command, timeout: Duration) -> Result<Finished, RunError> {
    let started = Instant::now();
    let deadline = started + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(RunError::Spawn)?;
    let pipes =
        drain(child.stdout.take()).and_then(|stdout| Ok((stdout, drain(child.stderr.take())?)));
    let (stdout, stderr) = match pipes {
        Ok(pipes) => pipes,
        Err(error) => {
            reap(&mut child);
            return Err(RunError::Spawn(error));
        }
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                reap(&mut child);
                return Err(RunError::Timeout);
            }
            Ok(None) => thread::sleep(poll_pause(started.elapsed())),
            Err(error) => {
                reap(&mut child);
                return Err(RunError::Spawn(error));
            }
        }
    };
    // ssh is done. Anything it left behind holding our pipes gets until the deadline, then the
    // group is killed so the readers see EOF and ssh's own answer stands.
    let stdout = collect(stdout, deadline, &child);
    let stderr = collect(stderr, deadline, &child);
    Ok(Finished {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// How long to wait before checking again whether ssh exited, after it has run for `ran`: an
/// eighth of that, within [`POLL_MIN`] and [`POLL_MAX`]. A typical `ssh -G` exits in about 10 ms
/// and is seen within a millisecond; a hung one costs a few hundred wake-ups before the deadline.
fn poll_pause(ran: Duration) -> Duration {
    (ran / 8).clamp(POLL_MIN, POLL_MAX)
}

/// A reader thread's chunks, sent as they arrive so the wait for them can be bounded. Fails only
/// if the OS refuses a thread.
fn drain(pipe: Option<impl Read + Send + 'static>) -> io::Result<mpsc::Receiver<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("ssh-pipe".to_owned())
        .spawn(move || {
            let Some(pipe) = pipe else { return };
            let mut pipe = pipe.take(OUTPUT_MAX);
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 || sender.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        })?;
    Ok(receiver)
}

/// Everything the pipe carried before the deadline. Past it, the group is killed and whatever a
/// holder outside the group still owes is abandoned after a short grace.
fn collect(reader: mpsc::Receiver<Vec<u8>>, deadline: Instant, child: &Child) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut until = deadline;
    let mut killed = false;
    loop {
        match reader.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(chunk) => bytes.extend(chunk),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) if killed => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                kill_group(child);
                killed = true;
                until = Instant::now() + GRACE;
            }
        }
    }
    bytes
}

/// Kill ssh and everything it started (a `Match exec` child, a backgrounded helper). The group
/// id is the child's pid because `run` makes it the leader of a new group.
fn kill_group(child: &Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = signal::killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

fn reap(child: &mut Child) {
    kill_group(child);
    let _ = child.kill();
    let _ = child.wait();
}

fn parse_g(stdout: &str) -> Preview {
    let lines = stdout.lines().filter_map(|line| {
        let (word, value) = line.split_once(' ')?;
        let key = KEYS.iter().find(|key| **key == word)?;
        Some((*key, printable(value)))
    });
    Preview(lines.collect())
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    fn fake(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/bin")
            .join(name)
    }

    fn host(name: &str) -> Host {
        Host::literal(name).unwrap()
    }

    const PATIENT: Duration = Duration::from_secs(30);

    #[test]
    fn parse_g_keeps_five_keys_in_ssh_order() {
        let stdout = "host oldstg-db\nuser ubuntu\nhostname 183.90.170.152\nport 12345\n\
                      addressfamily any\nremotecommand sudo ssh -t ubuntu@10.148.0.31\n";
        let preview = parse_g(stdout);
        let got: Vec<_> = preview.lines().collect();
        assert_eq!(
            got,
            [
                ("user", "ubuntu"),
                ("hostname", "183.90.170.152"),
                ("port", "12345"),
                ("remotecommand", "sudo ssh -t ubuntu@10.148.0.31"),
            ]
        );
    }

    #[test]
    fn the_route_is_picked_by_key_whatever_order_ssh_printed() {
        let preview = Preview::parse(
            "proxyjump stg-bastion\nport 2222\nremotecommand sudo -i\nhostname 10.0.0.5\nuser ops\n",
        );
        assert_eq!(
            preview.route(),
            Some(Route {
                user: Some("ops"),
                hostname: "10.0.0.5",
                port: Some("2222"),
                via: Some("stg-bastion"),
                runs: Some("sudo -i"),
            })
        );
    }

    #[test]
    fn the_target_is_user_at_hostname_colon_port_with_what_is_there() {
        let route = |user, port| Route {
            user,
            hostname: "10.0.0.5",
            port,
            via: Some("ignored"),
            runs: Some("ignored"),
        };
        assert_eq!(route(Some("ops"), Some("22")).target(), "ops@10.0.0.5:22");
        assert_eq!(route(None, Some("22")).target(), "10.0.0.5:22");
        assert_eq!(route(Some("ops"), None).target(), "ops@10.0.0.5");
        assert_eq!(route(None, None).target(), "10.0.0.5");
    }

    #[test]
    fn the_route_keeps_the_default_port_and_leaves_out_what_ssh_did_not_print() {
        let preview = Preview::parse("user ubuntu\nhostname 192.0.2.11\nport 22\n");
        assert_eq!(
            preview.route(),
            Some(Route {
                user: Some("ubuntu"),
                hostname: "192.0.2.11",
                port: Some("22"),
                via: None,
                runs: None,
            })
        );
    }

    #[test]
    fn there_is_no_route_without_a_hostname_and_an_empty_piece_is_absent() {
        assert_eq!(Preview::parse("user ubuntu\nport 22\n").route(), None);
        assert_eq!(Preview::parse("").route(), None);
        let preview = Preview::parse("user \nhostname a\nproxyjump  \n");
        assert_eq!(
            preview.route(),
            Some(Route {
                user: None,
                hostname: "a",
                port: None,
                via: None,
                runs: None,
            })
        );
    }

    #[test]
    fn the_headline_is_the_first_line_ssh_said() {
        let ssh = |stderr: &str| ResolveError::Ssh {
            code: Some(255),
            stderr: stderr.to_owned(),
        };
        assert_eq!(
            ssh("/home/me/.ssh/config line 12: Bad configuration option: foo\n/home/me/.ssh/config: terminating, 1 bad configuration options").headline(),
            "ssh -G failed: /home/me/.ssh/config line 12: Bad configuration option: foo"
        );
        assert_eq!(
            ssh("\n  \n  second  \nthird").headline(),
            "ssh -G failed: second",
            "blank lines and indentation are skipped"
        );
        assert_eq!(
            ssh("bad \x1b[31moption\x07\tx").headline(),
            "ssh -G failed: bad  [31moption  x"
        );
    }

    #[test_case("/home/me/.ssh/config: line 12: Bad configuration option: foo\n/home/me/.ssh/config: terminating, 1 bad configuration options", true; "openssh")]
    #[test_case("/etc/ssh/ssh_config line 3: Unsupported option \"rsaauthentication\"", true; "no colon before line")]
    #[test_case("/home/me/.ssh/config: terminating, 1 bad configuration options", false; "no line")]
    #[test_case("command line: bad", false; "line without a number")]
    #[test_case("", false; "nothing said")]
    fn ssh_names_a_line_only_when_line_comes_with_a_number(stderr: &str, named: bool) {
        let error = ResolveError::Ssh {
            code: Some(255),
            stderr: stderr.to_owned(),
        };
        assert_eq!(error.names_a_line(), named);
    }

    #[test]
    fn other_failures_name_no_line() {
        assert!(!ResolveError::Timeout.names_a_line());
        assert!(!ResolveError::Spawn(io::Error::other("line 3")).names_a_line());
    }

    #[test]
    fn the_headline_reads_as_the_other_failures_already_do() {
        let silent = ResolveError::Ssh {
            code: Some(255),
            stderr: String::new(),
        };
        assert_eq!(silent.headline(), "ssh -G exited with 255");
        let killed = ResolveError::Ssh {
            code: None,
            stderr: String::new(),
        };
        assert_eq!(killed.headline(), "ssh -G was killed by a signal");
        assert_eq!(
            ResolveError::Timeout.headline(),
            "ssh -G gave no answer within 2 s"
        );
        let spawn = ResolveError::Spawn(io::Error::other("no such file\nor directory"));
        assert_eq!(spawn.headline(), "cannot run ssh -G: no such file");
    }

    #[test_case("OpenSSH_9.6p1, OpenSSL 3.0.13\n", "", "OpenSSH_9.6p1, OpenSSL 3.0.13"; "stderr")]
    #[test_case("\n  OpenSSH_9.6p1  \nsecond\n", "", "OpenSSH_9.6p1"; "blank lines and indentation are skipped")]
    #[test_case("", "OpenSSH_9.6p1\n", "OpenSSH_9.6p1"; "stdout when stderr says nothing")]
    #[test_case("from stderr", "from stdout", "from stderr"; "stderr first")]
    #[test_case(" \n", "\n", ""; "nothing printed")]
    fn the_version_is_the_first_line_ssh_printed(stderr: &str, stdout: &str, want: &str) {
        assert_eq!(version_line(stderr, stdout).unwrap_or_default(), want);
    }

    #[test_case(0, 1_000; "at once, the shortest wait")]
    #[test_case(8_000, 1_000; "an eighth of 8 ms")]
    #[test_case(10_000, 1_250; "an eighth of a typical ssh -G")]
    #[test_case(64_000, 8_000; "an eighth of 64 ms")]
    #[test_case(2_000_000, 8_000; "near the deadline, the longest wait")]
    fn the_wait_for_ssh_to_exit_grows_with_its_run_time(ran_us: u64, want_us: u64) {
        assert_eq!(
            poll_pause(Duration::from_micros(ran_us)),
            Duration::from_micros(want_us)
        );
    }

    #[test]
    fn version_asks_ssh_dash_v_and_returns_its_first_line() {
        let line = version_with(fake("ssh-ok").as_os_str(), PATIENT).unwrap();
        assert_eq!(
            line,
            "OpenSSH_9.6p1 Ubuntu-3ubuntu13.5, OpenSSL 3.0.13 30 Jan 2024"
        );
    }

    #[test]
    fn version_reports_a_missing_program_with_its_own_error_kind() {
        let error =
            version_with(OsStr::new("/nonexistent/ssh"), Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn version_reports_a_failing_ssh_by_its_exit_status() {
        let error = version_with(fake("ssh-bad-config").as_os_str(), PATIENT).unwrap_err();
        assert_eq!(error.to_string(), "exited with 255");
    }

    #[test]
    fn version_kills_a_hung_ssh_at_the_deadline() {
        let started = Instant::now();
        let error =
            version_with(fake("ssh-hang").as_os_str(), Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "no answer within 2 s");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(test: &str) -> Scratch {
            let dir = env::temp_dir().join(format!("keyway-find-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn ssh(&self, sub: &str, mode: u32) -> PathBuf {
            let dir = self.0.join(sub);
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join(SSH);
            fs::write(&file, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            dir
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn find_takes_the_first_executable_ssh_on_the_path() {
        let scratch = Scratch::new("first");
        let plain = scratch.ssh("plain", 0o644);
        let first = scratch.ssh("first", 0o755);
        let second = scratch.ssh("second", 0o755);
        let path = env::join_paths([scratch.0.join("none"), plain, first.clone(), second]).unwrap();
        assert_eq!(find_in(Some(&path)).unwrap().0, first.join(SSH));
    }

    #[test]
    fn find_without_an_ssh_reads_as_a_failed_exec() {
        let scratch = Scratch::new("none");
        let plain = scratch.ssh("plain", 0o644);
        let path = env::join_paths([scratch.0.join("none"), plain, scratch.0.clone()]).unwrap();
        let error = find_in(Some(&path)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "No such file or directory (os error 2)");
    }

    #[test]
    fn the_command_is_ssh_double_dash_host() {
        assert_eq!(command(&host("stg-consul1")), ["ssh", "--", "stg-consul1"]);
    }

    #[test]
    fn parse_is_the_public_face_of_parse_g() {
        let stdout = "user ubuntu\nport 22\n";
        assert_eq!(Preview::parse(stdout), parse_g(stdout));
    }

    #[test]
    fn parse_g_ignores_other_keys_and_bare_words() {
        let preview = parse_g("hostnamex a\nuserknownhostsfile x\nport\nproxyjump a, b\r\n");
        let got: Vec<_> = preview.lines().collect();
        assert_eq!(got, [("proxyjump", "a, b")]);
        assert_eq!(parse_g("").lines().count(), 0);
    }

    #[test]
    fn parse_g_turns_control_characters_into_spaces() {
        let preview = parse_g("remotecommand echo \u{1b}[31mhi\u{7}\n");
        let got: Vec<_> = preview.lines().collect();
        assert_eq!(got, [("remotecommand", "echo  [31mhi ")]);
    }

    #[test]
    fn resolve_passes_double_dash_and_resolves() {
        let preview = resolve_with(fake("ssh-ok").as_os_str(), &host("web-1"), PATIENT).unwrap();
        let got: Vec<_> = preview.lines().collect();
        assert_eq!(
            got,
            [
                ("user", "ubuntu"),
                ("hostname", "192.0.2.10"),
                ("port", "22"),
                ("proxyjump", "new-bastion"),
            ]
        );
    }

    #[test]
    fn resolve_reports_ssh_errors_without_the_tty_notice() {
        let error =
            resolve_with(fake("ssh-bad-config").as_os_str(), &host("web-1"), PATIENT).unwrap_err();
        let ResolveError::Ssh { code, stderr } = &error else {
            panic!("expected Ssh, got {error:?}");
        };
        assert_eq!(*code, Some(255));
        assert_eq!(
            stderr,
            "/home/me/.ssh/config.d/bad.conf line 2: Invalid ProxyJump \"x:%p\"\n\
             /home/me/.ssh/config: terminating, 1 bad configuration options"
        );
        assert_eq!(error.to_string(), *stderr);
    }

    #[test]
    fn resolve_kills_a_hung_ssh_at_the_deadline() {
        let started = Instant::now();
        let error = resolve_with(
            fake("ssh-hang").as_os_str(),
            &host("web-1"),
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(matches!(error, ResolveError::Timeout), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
    }

    /// A fresh directory and the pid file inside it that a `*-pid` fake writes to.
    fn pid_file(test: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("keyway-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pid");
        (dir, file)
    }

    /// Long enough for a `*-pid` fake to start and write its pid file on a busy machine. Once
    /// `run` kills the group a pid file not yet written never will be, so the timeout tests need
    /// this room as much as the ones that expect an answer.
    const ROOM: Duration = Duration::from_secs(5);

    /// Well short of the `sleep 30` each `*-pid` fake leaves behind: an answer that came back
    /// before this did not wait for it.
    const HOLDER_IGNORED: Duration = Duration::from_secs(15);

    /// The pid a `*-pid` fake wrote, killed when the test ends, panicking or not, so a failing
    /// test never leaves a `sleep 30` behind.
    struct KillOnDrop(String);

    impl KillOnDrop {
        fn read(pid_file: &Path) -> Self {
            let pid = std::fs::read_to_string(pid_file)
                .unwrap_or_else(|error| panic!("the fake wrote no pid to {pid_file:?}: {error}"));
            Self(pid.trim().to_owned())
        }
    }

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = Command::new("kill")
                .args(["-9", &self.0])
                .stderr(Stdio::null())
                .status();
        }
    }

    /// Whether `pid` still runs a second after the call. A killed grandchild is reaped by init,
    /// not by us, so it can take a moment to disappear.
    fn is_alive(pid: &str) -> bool {
        let started = Instant::now();
        loop {
            let alive = Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive || started.elapsed() > Duration::from_secs(1) {
                return alive;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_timed_out_ssh_is_killed_and_reaped() {
        let (dir, pid_file) = pid_file("reap");
        let error = resolve_with(
            fake("ssh-hang-pid").as_os_str(),
            &host(pid_file.to_str().unwrap()),
            ROOM,
        )
        .unwrap_err();
        let pid = KillOnDrop::read(&pid_file);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(error, ResolveError::Timeout), "{error:?}");
        assert!(!is_alive(&pid.0), "pid {} outlived the timeout", pid.0);
    }

    #[test]
    fn an_orphan_holding_the_pipe_does_not_delay_the_answer() {
        let (dir, pid_file) = pid_file("orphan");
        let started = Instant::now();
        let result = resolve_with(
            fake("ssh-orphan-pid").as_os_str(),
            &host(pid_file.to_str().unwrap()),
            ROOM,
        );
        let took = started.elapsed();
        let pid = KillOnDrop::read(&pid_file);
        std::fs::remove_dir_all(&dir).unwrap();
        let preview = result.unwrap();
        assert_eq!(
            preview.route().map(|route| route.hostname),
            Some("192.0.2.10")
        );
        assert!(took < HOLDER_IGNORED, "{took:?}");
        assert!(!is_alive(&pid.0), "orphan {} outlived the answer", pid.0);
    }

    #[test]
    fn a_holder_outside_the_group_does_not_delay_the_answer() {
        let (dir, pid_file) = pid_file("setsid");
        let started = Instant::now();
        let result = resolve_with(
            fake("ssh-setsid-pid").as_os_str(),
            &host(pid_file.to_str().unwrap()),
            ROOM,
        );
        let took = started.elapsed();
        let _holder = KillOnDrop::read(&pid_file);
        std::fs::remove_dir_all(&dir).unwrap();
        let preview = result.unwrap();
        assert_eq!(
            preview.route().map(|route| route.hostname),
            Some("192.0.2.10")
        );
        assert!(took < HOLDER_IGNORED, "{took:?}");
    }

    #[test]
    fn a_hung_ssh_takes_its_children_with_it() {
        let (dir, pid_file) = pid_file("hang-child");
        let started = Instant::now();
        let error = resolve_with(
            fake("ssh-hang-child-pid").as_os_str(),
            &host(pid_file.to_str().unwrap()),
            ROOM,
        )
        .unwrap_err();
        let took = started.elapsed();
        let pid = KillOnDrop::read(&pid_file);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(error, ResolveError::Timeout), "{error:?}");
        assert!(took < HOLDER_IGNORED, "{took:?}");
        assert!(!is_alive(&pid.0), "child {} outlived the timeout", pid.0);
    }

    #[test]
    fn resolve_reports_a_missing_program() {
        let error = resolve_with(
            OsStr::new("/nonexistent/ssh"),
            &host("web-1"),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(matches!(error, ResolveError::Spawn(_)), "{error:?}");
        assert!(error.to_string().starts_with("cannot run ssh -G: "));
        assert!(std::error::Error::source(&error).is_some());
        assert!(std::error::Error::source(&ResolveError::Timeout).is_none());
    }

    #[test]
    fn errors_read_as_one_message() {
        assert_eq!(
            ResolveError::Timeout.to_string(),
            "ssh -G gave no answer within 2 s"
        );
        let silent = ResolveError::Ssh {
            code: Some(255),
            stderr: String::new(),
        };
        assert_eq!(silent.to_string(), "ssh -G exited with 255");
        let loud = ResolveError::Ssh {
            code: Some(255),
            stderr: "Bad port".to_owned(),
        };
        assert_eq!(
            loud.to_string(),
            "Bad port",
            "stderr wins over the exit code"
        );
        let killed = ResolveError::Ssh {
            code: None,
            stderr: String::new(),
        };
        assert_eq!(killed.to_string(), "ssh -G was killed by a signal");
    }

    #[test]
    fn only_a_timeout_is_transient() {
        let cases = [
            (ResolveError::Timeout, true),
            (ResolveError::Spawn(io::Error::other("no ssh")), false),
            (
                ResolveError::Ssh {
                    code: Some(255),
                    stderr: "Bad port".to_owned(),
                },
                false,
            ),
            (
                ResolveError::Ssh {
                    code: None,
                    stderr: String::new(),
                },
                false,
            ),
        ];
        for (error, want) in cases {
            assert_eq!(error.is_transient(), want, "{error}");
        }
    }

    #[test]
    fn every_exit_code_is_reported_as_it_is() {
        for code in 0..=255 {
            let result = resolve_with(
                fake("ssh-exit").as_os_str(),
                &host(&code.to_string()),
                PATIENT,
            );
            match result {
                Ok(preview) => assert_eq!((code, preview.lines().count()), (0, 0)),
                Err(ResolveError::Ssh { code: got, stderr }) => {
                    assert_eq!((got, stderr.as_str()), (Some(code), ""));
                }
                Err(error) => panic!("{code}: {error}"),
            }
        }
    }

    #[test]
    fn an_ssh_that_a_signal_kills_has_no_exit_code() {
        for signal in ["TERM", "KILL", "SEGV", "PIPE"] {
            let error =
                resolve_with(fake("ssh-signal").as_os_str(), &host(signal), PATIENT).unwrap_err();
            assert!(
                matches!(error, ResolveError::Ssh { code: None, .. }),
                "{signal}: {error:?}"
            );
        }
    }

    #[test]
    fn an_ssh_that_closes_its_pipes_and_hangs_is_killed_and_reaped() {
        let (dir, pid_file) = pid_file("closed");
        let error = resolve_with(
            fake("ssh-closed-pipes-pid").as_os_str(),
            &host(pid_file.to_str().unwrap()),
            Duration::from_secs(2),
        )
        .unwrap_err();
        let pid = KillOnDrop::read(&pid_file);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(error, ResolveError::Timeout), "{error:?}");
        assert!(!is_alive(&pid.0), "pid {} outlived the timeout", pid.0);
    }

    #[test_case("self"; "ssh")]
    #[test_case("helper"; "a helper outside the group")]
    fn output_without_end_is_cut_off(who: &str) {
        let mut command = Command::new(fake("ssh-flood"));
        command.args(["-G", "--", who]);
        let Ok(finished) = run(command, PATIENT) else {
            panic!("the flood ends");
        };
        assert!(finished.stdout.starts_with("hostname 192.0.2.10\n"));
        assert!(
            finished.stdout.len() <= 1024 * 1024,
            "{}",
            finished.stdout.len()
        );
    }
}
