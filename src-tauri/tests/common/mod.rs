//! Shared harness for the real-PTY tests. Each session runs `zsh -l` through the shim with the user's real
//! startup files. zsh with oh-my-zsh's `share_history` appends every command to HISTFILE, so each test session
//! gets a temporary real ZDOTDIR whose wrapper files source the user's own $HOME files and then point HISTFILE
//! into a temp directory. The user's real history file is never written by these tests.
//! Sessions are killed with SIGKILL on drop. Tests run one at a time (a global lock) so timing
//! assertions are not disturbed by each other.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use watt_terminal_lib::core::observer::{InputState, ScreenSnapshot};
use watt_terminal_lib::core::pty::OutputSink;
use watt_terminal_lib::core::record::{Record, Source};
use watt_terminal_lib::core::session::{Session, SpawnConfig};

static SERIAL: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

type Hook = Box<dyn FnMut(&[u8]) + Send>;

pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct ChanSink(pub mpsc::Sender<Vec<u8>>);

impl OutputSink for ChanSink {
    fn output(&mut self, bytes: &[u8]) {
        let _ = self.0.send(bytes.to_vec());
    }
}

pub fn unique_name(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("watt-terminal-test-{}-{n}-{tag}", std::process::id()))
}

/// Temporary real ZDOTDIR: wrapper files that source the user's own $HOME files, then point HISTFILE at a temp file.
pub fn make_real_home() -> PathBuf {
    let dir = unique_name("zdot");
    fs::create_dir_all(&dir).expect("create real zdotdir");
    let source = |name: &str| format!("[[ -r \"$HOME/{name}\" ]] && source \"$HOME/{name}\"\n");
    fs::write(dir.join(".zshenv"), source(".zshenv")).expect("write");
    fs::write(dir.join(".zprofile"), source(".zprofile")).expect("write");
    fs::write(dir.join(".zlogin"), source(".zlogin")).expect("write");
    let mut rc = source(".zshrc");
    // HISTSIZE/SAVEHIST: zsh defaults (SAVEHIST=0 on Debian) would make `fc -W` write nothing.
    rc.push_str(&format!("HISTFILE='{}'\nHISTSIZE=100\nSAVEHIST=100\n", dir.join(".zsh_history").display()));
    fs::write(dir.join(".zshrc"), rc).expect("write");
    dir
}

/// A running session plus its temporary real ZDOTDIR. Dropping it kills the shell, then removes the directory.
pub struct Harness {
    session: Option<Arc<Session>>,
    pub home: PathBuf,
}

impl Harness {
    pub fn arc(&self) -> Arc<Session> {
        self.session.clone().expect("session")
    }
}

impl Deref for Harness {
    type Target = Session;
    fn deref(&self) -> &Session {
        self.session.as_ref().expect("session")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        drop(self.session.take());
        let _ = fs::remove_dir_all(&self.home);
    }
}

/// Starts a session. A renderer thread receives every output chunk, runs `hook` on it, and acks it.
/// The renderer holds only a Weak reference, so dropping the Harness tears the session down.
pub fn start_with_hook(hook: Option<Hook>) -> Harness {
    start_inner(hook, None)
}

/// Like `start`, but the shell's HISTFILE is set to `histfile` by the shim (the WATT_HISTFILE path).
pub fn start_with_histfile(histfile: &Path) -> Harness {
    start_inner(None, Some(histfile.to_path_buf()))
}

/// Like `start`, with `extra` appended to the user's .zshrc in the temporary home, before the shell reads it.
pub fn start_with_zshrc(extra: &str) -> Harness {
    start_inner_rc(None, None, extra)
}

fn start_inner(hook: Option<Hook>, histfile: Option<PathBuf>) -> Harness {
    start_inner_rc(hook, histfile, "")
}

fn start_inner_rc(hook: Option<Hook>, histfile: Option<PathBuf>, extra_rc: &str) -> Harness {
    let home = make_real_home();
    if !extra_rc.is_empty() {
        let rc = home.join(".zshrc");
        let mut text = fs::read_to_string(&rc).expect("read the temporary .zshrc");
        text.push_str(extra_rc);
        fs::write(&rc, text).expect("write the temporary .zshrc");
    }
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let id = format!("t{}", NEXT_ID.fetch_add(1, Ordering::SeqCst));
    let cfg = SpawnConfig { rows: 30, cols: 120, real_zdotdir: Some(home.clone()), histfile, start_dir: None };
    let session = Arc::new(Session::spawn(&id, cfg, Box::new(ChanSink(tx))).expect("spawn session"));
    let weak: Weak<Session> = Arc::downgrade(&session);
    thread::spawn(move || {
        let mut hook = hook;
        for chunk in rx {
            if let Some(h) = hook.as_mut() {
                h(&chunk);
            }
            if let Some(s) = weak.upgrade() {
                s.ack(chunk.len());
            }
        }
    });
    Harness { session: Some(session), home }
}

pub fn start() -> Harness {
    start_with_hook(None)
}

pub fn wait_until<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() >= end {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn wait_state(s: &Session, want: InputState, timeout: Duration) -> bool {
    wait_until(timeout, || (s.state() == want).then_some(())).is_some()
}

pub fn wait_prompt(s: &Session) {
    if wait_state(s, InputState::Prompt, Duration::from_secs(20)) {
        return;
    }
    panic!("never reached prompt
{}", status_report(s));
}

/// `wait_prompt` for a session from `start_recording`. On timeout the panic names what the harness can see: state,
/// activity, observer status, foreground, stats, the screen rows, the records, and the tail of the raw PTY output.
pub fn wait_prompt_diag(s: &Session, raw: &Mutex<Vec<u8>>) {
    if wait_state(s, InputState::Prompt, Duration::from_secs(20)) {
        return;
    }
    let bytes = raw.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let tail = &bytes[bytes.len().saturating_sub(4096)..];
    panic!(
        "never reached prompt
{}
raw bytes total={} tail(4096)={:?}",
        status_report(s),
        bytes.len(),
        String::from_utf8_lossy(tail),
    );
}

/// What the harness can see of a session, without the raw PTY bytes: state, pids, activity, foreground, stats, records and
/// the screen rows. The procfs fields (`/proc/<pid>/stat`, `wchan`) show the shell's scheduler state and kernel wait
/// channel, to tell a live shell that is not reading from a dead one. Linux only; elsewhere those files do not exist and
/// the fields are empty.
fn status_report(s: &Session) -> String {
    let snap = s.screen_snapshot();
    let pid = s.shell_pid();
    let proc = pid.map(|p| {
        let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap_or_default();
        let wchan = std::fs::read_to_string(format!("/proc/{p}/wchan")).unwrap_or_default();
        format!("stat={:?} wchan={:?}", stat.trim(), wchan.trim())
    });
    format!(
        "state={:?}
shell_pid={:?} proc: {}
activity={:?} observer={:?} integration={:?}
foreground={:?}
stats={:?} user_writes={} typed_since_prompt={}
records={:?}
screen size={:?} cursor={:?} alternate={}
rows:
{}",
        s.state(),
        pid,
        proc.unwrap_or_default(),
        s.activity(),
        s.observer_status(),
        s.integration_status(),
        s.foreground(),
        s.stats(),
        s.user_writes(),
        s.user_typed_since_prompt(),
        s.records(),
        snap.size,
        snap.cursor,
        snap.alternate_screen,
        snap.rows.iter().enumerate().map(|(i, r)| format!("  {i:2}|{r}")).collect::<Vec<_>>().join("
"),
    )
}

/// How long the screen must be still before a started program counts as up in `wait_program_up`.
pub const PROGRAM_QUIET: Duration = Duration::from_millis(500);

/// Waits until the program `command` started is up: it holds the foreground, the last non-blank row is not the echo of
/// the command (so something new was drawn after it), and the screen has been still for `PROGRAM_QUIET`. An integration
/// types Ctrl-C first, which kills a shell that has not drawn its prompt yet, so the tests that integrate wait for this.
/// False on timeout.
pub fn wait_program_up(s: &Session, command: &str) -> bool {
    let end = Instant::now() + Duration::from_secs(20);
    let mut seen = s.activity().screen_gen;
    let mut still_since = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(20));
        let generation = s.activity().screen_gen;
        if generation != seen {
            seen = generation;
            still_since = Instant::now();
        }
        let rows = s.screen_snapshot().rows;
        let fresh_prompt = rows.iter().rev().find(|r| !r.trim().is_empty()).is_some_and(|r| !r.contains(command));
        if s.foreground().is_some() && fresh_prompt && still_since.elapsed() >= PROGRAM_QUIET {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
    }
}

/// Submits `cmd` at a prompt, waits for its D, then for the next prompt. Returns the completed record.
pub fn run(s: &Session, cmd: &str) -> Record {
    wait_prompt(s);
    s.submit(Source::User, cmd).expect("submit at prompt");
    let id = wait_until(Duration::from_secs(20), || {
        s.records().iter().find(|r| r.command == cmd && r.exit_code.is_some()).map(|r| r.id)
    })
    .unwrap_or_else(|| panic!("no finished record for {cmd:?}; records={:?}", s.records()));
    wait_prompt(s);
    s.get_record(id).expect("record by id")
}

/// Waits for an already-submitted command to finish, then for the prompt.
pub fn run_finish(s: &Session, cmd: &str) -> Record {
    let id = wait_until(Duration::from_secs(20), || {
        s.records().iter().find(|r| r.command == cmd && r.exit_code.is_some()).map(|r| r.id)
    })
    .unwrap_or_else(|| panic!("command did not finish: {cmd:?}"));
    wait_prompt(s);
    s.get_record(id).expect("record")
}

pub fn snapshot(s: &Session) -> ScreenSnapshot {
    s.screen_snapshot()
}

/// Starts a session whose raw output bytes are copied into the returned buffer, before the renderer acks them.
pub fn start_recording() -> (Harness, Arc<Mutex<Vec<u8>>>) {
    let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = seen.clone();
    let s = start_with_hook(Some(Box::new(move |c: &[u8]| sink.lock().unwrap().extend_from_slice(c))));
    (s, seen)
}

fn find_last(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?.windows(needle.len()).rposition(|w| w == needle).map(|p| p + from)
}

fn find_first(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// The bytes between the last prompt start (OSC 133;A) at or after `from` and the prompt end (OSC 133;B) that
/// follows it: whatever the shell draws before the prompt text, then the prompt text. None until B has arrived.
pub fn prompt_bytes(buf: &[u8], from: usize, nonce: &str) -> Option<Vec<u8>> {
    let a = format!("\x1b]133;A;n={nonce}\x1b\\");
    let b = format!("\x1b]133;B;n={nonce}\x1b\\");
    let a_at = find_last(buf, a.as_bytes(), from)?;
    let body = a_at + a.len();
    let b_at = find_first(buf, b.as_bytes(), body)?;
    Some(buf[body..b_at].to_vec())
}

/// True when the prompt body starts with a line break (CR LF from the PTY, or a bare LF) before any prompt text.
pub fn starts_with_blank_row(body: &[u8]) -> bool {
    body.iter().copied().find(|&b| b != b'\r') == Some(b'\n')
}
