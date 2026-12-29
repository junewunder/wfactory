use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::process::Command;

use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

#[derive(Debug)]
pub struct Terminal {
    pub person: File,
    screen: CString,
}

impl Terminal {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place that opens a terminal, and never as the controlling one"
    )]
    pub fn open() -> std::io::Result<Terminal> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
        #[cfg(target_os = "linux")]
        let flags = flags | OpenptFlags::CLOEXEC;
        let person = openpt(flags)?;
        #[cfg(not(target_os = "linux"))]
        rustix::io::fcntl_setfd(&person, rustix::io::FdFlags::CLOEXEC)?;
        grantpt(&person)?;
        unlockpt(&person)?;
        let screen = ptsname(&person, Vec::new())?;
        Ok(Terminal {
            person: File::from(person),
            screen,
        })
    }

    pub fn screen(&self) -> std::io::Result<OwnedFd> {
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
        Ok(rustix::fs::open(&self.screen, flags, Mode::empty())?)
    }
}

#[derive(Debug)]
pub struct Shown {
    pub code: Option<i32>,
    pub shown: String,
}

pub fn in_a_terminal(mut command: Command, typed: &str) -> std::io::Result<Shown> {
    let mut terminal = Terminal::open()?;
    command
        .stdin(terminal.screen()?)
        .stdout(terminal.screen()?)
        .stderr(terminal.screen()?);
    let mut child = command.spawn()?;
    drop(command);
    writeln!(terminal.person, "{typed}")?;
    let mut shown = Vec::new();
    let _fails_once_the_last_screen_closed = terminal.person.read_to_end(&mut shown);
    Ok(Shown {
        code: child.wait()?.code(),
        shown: String::from_utf8(shown)
            .map_err(std::io::Error::other)?
            .replace("\r\n", "\n"),
    })
}
