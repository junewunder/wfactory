use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_ulong};
use std::io::{Error, Result};
use std::os::fd::RawFd;
use std::path::Path;
use std::ptr::null;
use std::time::Duration;

pub const SIGHUP: c_int = 1;
pub const SIGINT: c_int = 2;
pub const SIGKILL: c_int = 9;
pub const SIGUSR1: c_int = 10;
pub const SIGPIPE: c_int = 13;
pub const SIGTERM: c_int = 15;
pub const SIGCHLD: c_int = 17;
pub const SIGCONT: c_int = 18;

const SIG_BLOCK: c_int = 0;
const SIG_SETMASK: c_int = 2;
const PR_SET_CHILD_SUBREAPER: c_int = 36;
const WNOHANG: c_int = 1;
const X_OK: c_int = 1;
const ESRCH: c_int = 3;
const ECHILD: c_int = 10;
const AT_PAGESZ: c_ulong = 6;
const AT_EXECFN: c_ulong = 31;

#[repr(C)]
#[derive(Clone, Copy)]
struct SignalSet([c_ulong; 128 / size_of::<c_ulong>()]);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Moment {
    seconds: c_long,
    fraction: c_long,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Usage {
    user: Moment,
    system: Moment,
    max_resident_kib: c_long,
    others: [c_long; 13],
}

unsafe extern "C" {
    fn _exit(code: c_int) -> !;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn close_range(first: c_uint, last: c_uint, flags: c_int) -> c_int;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn execve(
        path: *const c_char,
        arguments: *const *const c_char,
        environment: *const *const c_char,
    ) -> c_int;
    #[link_name = "fork"]
    fn c_fork() -> c_int;
    fn getauxval(what: c_ulong) -> c_ulong;
    #[link_name = "kill"]
    fn c_kill(pid: c_int, signal: c_int) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
    #[link_name = "setsid"]
    fn c_setsid() -> c_int;
    fn sigaddset(set: *mut SignalSet, signal: c_int) -> c_int;
    fn sigemptyset(set: *mut SignalSet) -> c_int;
    fn sigfillset(set: *mut SignalSet) -> c_int;
    fn sigprocmask(how: c_int, set: *const SignalSet, before: *mut SignalSet) -> c_int;
    fn sigtimedwait(set: *const SignalSet, info: *mut u8, limit: *const Moment) -> c_int;
    fn umask(mask: c_uint) -> c_uint;
    fn wait4(pid: c_int, status: *mut c_int, options: c_int, usage: *mut Usage) -> c_int;
}

fn checked(answer: c_int) -> Result<c_int> {
    if answer == -1 {
        return Err(Error::last_os_error());
    }
    Ok(answer)
}

fn c_text(text: impl Into<Vec<u8>>) -> Result<CString> {
    CString::new(text).map_err(Error::other)
}

pub fn started_as() -> String {
    unsafe {
        let name = getauxval(AT_EXECFN) as *const c_char;
        std::ffi::CStr::from_ptr(name)
            .to_string_lossy()
            .into_owned()
    }
}

pub fn page_size() -> u64 {
    unsafe { getauxval(AT_PAGESZ) }
}

pub fn exit_at_once(code: c_int) -> ! {
    unsafe { _exit(code) }
}

pub fn fork() -> Result<c_int> {
    checked(unsafe { c_fork() })
}

pub fn setsid() -> Result<()> {
    checked(unsafe { c_setsid() }).map(|_| ())
}

pub fn adopt_what_descendants_leave() -> Result<()> {
    let (on, unused): (c_ulong, c_ulong) = (1, 0);
    checked(unsafe { prctl(PR_SET_CHILD_SUBREAPER, on, unused, unused, unused) }).map(|_| ())
}

pub fn files_are_made_writable_by_their_owner_only() {
    unsafe {
        umask(0o022);
    }
}

pub fn can_run(path: &Path) -> bool {
    c_text(path.as_os_str().as_encoded_bytes())
        .is_ok_and(|path| unsafe { access(path.as_ptr(), X_OK) } == 0)
}

pub fn put_at(file: RawFd, at: RawFd) -> Result<()> {
    checked(unsafe { dup2(file, at) }).map(|_| ())
}

pub fn close_all_above_errors_but(kept: [RawFd; 2]) -> Result<()> {
    let mut kept = kept.map(RawFd::cast_unsigned);
    kept.sort_unstable();
    let [first, second] = kept;
    for (from, to) in [
        (3, first - 1),
        (first + 1, second - 1),
        (second + 1, c_uint::MAX),
    ] {
        if from <= to {
            checked(unsafe { close_range(from, to, 0) })?;
        }
    }
    Ok(())
}

pub fn become_program(path: &Path, arguments: &[String], environment: &[String]) -> Result<()> {
    let path = c_text(path.as_os_str().as_encoded_bytes())?;
    let c_texts = |texts: &[String]| -> Result<Vec<CString>> {
        texts.iter().map(|text| c_text(text.as_str())).collect()
    };
    let (arguments, environment) = (c_texts(arguments)?, c_texts(environment)?);
    let pointers = |texts: &[CString]| -> Vec<*const c_char> {
        texts
            .iter()
            .map(|text| text.as_ptr())
            .chain([null()])
            .collect()
    };
    let (arguments, environment) = (pointers(&arguments), pointers(&environment));
    checked(unsafe { execve(path.as_ptr(), arguments.as_ptr(), environment.as_ptr()) }).map(|_| ())
}

pub fn kill(pid: c_int, signal: c_int) -> Result<bool> {
    match checked(unsafe { c_kill(pid, signal) }) {
        Ok(_) => Ok(true),
        Err(error) if error.raw_os_error() == Some(ESRCH) => Ok(false),
        Err(error) => Err(error),
    }
}

fn set_of(signals: &[c_int]) -> SignalSet {
    let mut set = SignalSet([0; _]);
    unsafe {
        sigemptyset(&mut set);
        for signal in signals {
            sigaddset(&mut set, *signal);
        }
    }
    set
}

pub fn hold_back_every_signal() -> Result<()> {
    let mut every = set_of(&[]);
    checked(unsafe {
        sigfillset(&mut every);
        sigprocmask(SIG_BLOCK, &every, std::ptr::null_mut())
    })
    .map(|_| ())
}

pub fn let_every_signal_through() -> Result<()> {
    checked(unsafe { sigprocmask(SIG_SETMASK, &set_of(&[]), std::ptr::null_mut()) }).map(|_| ())
}

pub fn wait_for_a_signal(signals: &[c_int], limit: Duration) {
    let limit = Moment {
        seconds: limit.as_secs() as c_long,
        fraction: c_long::from(limit.subsec_nanos()),
    };
    unsafe {
        sigtimedwait(&set_of(signals), std::ptr::null_mut(), &limit);
    }
}

pub struct Reaped {
    pub pid: c_int,
    pub status: c_int,
    pub max_resident: u64,
    pub cpu_ns: u64,
}

fn reap(pid: c_int, options: c_int) -> Result<Option<Reaped>> {
    let (mut status, mut usage) = (0, Usage::default());
    match checked(unsafe { wait4(pid, &mut status, options, &mut usage) }) {
        Ok(0) => Ok(None),
        Ok(pid) => Ok(Some(Reaped {
            pid,
            status,
            max_resident: usage.max_resident_kib.cast_unsigned() * 1024,
            cpu_ns: [usage.user, usage.system]
                .map(|used| (used.seconds * 1_000_000 + used.fraction).cast_unsigned() * 1000)
                .iter()
                .sum(),
        })),
        Err(error) if error.raw_os_error() == Some(ECHILD) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn wait_for(pid: c_int) -> Result<()> {
    reap(pid, 0).map(|_| ())
}

pub fn reap_any_that_ended() -> Result<Option<Reaped>> {
    reap(-1, WNOHANG)
}
