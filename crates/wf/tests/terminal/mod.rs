use std::fs::File;
use std::io::{Read, Write};
use std::process::Command;

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

pub struct Shown {
    pub code: Option<i32>,
    pub shown: String,
}

pub fn in_a_terminal(mut command: Command, typed: &str) -> Shown {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let screen = || {
        let mut options = File::options();
        options.read(true).write(true);
        options.open(name.to_str().unwrap()).unwrap()
    };
    let mut person = File::from(master);
    command.stdin(screen()).stdout(screen()).stderr(screen());
    let mut child = command.spawn().unwrap();
    drop(command);
    writeln!(person, "{typed}").unwrap();
    let mut shown = Vec::new();
    let _fails_once_the_last_screen_closed = person.read_to_end(&mut shown);
    Shown {
        code: child.wait().unwrap().code(),
        shown: String::from_utf8(shown).unwrap().replace("\r\n", "\n"),
    }
}
