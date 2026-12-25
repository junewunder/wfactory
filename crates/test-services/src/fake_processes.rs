use jiff::Timestamp;
use os::{ListedProcess, Processes, ProcessesUnread, StartedProcess};

#[derive(Debug, Clone)]
pub struct FakeProcesses {
    listed: Result<Vec<ListedProcess>, ProcessesUnread>,
}

impl FakeProcesses {
    pub fn listing(listed: Vec<ListedProcess>) -> FakeProcesses {
        FakeProcesses { listed: Ok(listed) }
    }

    pub fn unread(why: &str) -> FakeProcesses {
        FakeProcesses {
            listed: Err(ProcessesUnread {
                why: why.to_owned(),
            }),
        }
    }

    pub fn one(pid: u32, started_at: Timestamp) -> ListedProcess {
        ListedProcess {
            process: StartedProcess { pid, started_at },
            parent: 1,
            group: Some(pid),
            ended: false,
            memory_bytes: 0,
            command: String::from("made-up"),
        }
    }
}

impl Processes for FakeProcesses {
    fn list(&self) -> Result<Vec<ListedProcess>, ProcessesUnread> {
        self.listed.clone()
    }
}
