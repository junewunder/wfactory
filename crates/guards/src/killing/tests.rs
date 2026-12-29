use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use os::{JobName, ListedProcess};
use wf::report::shell::{Variables, everything_ran, everything_ran_from, pipelines};

use super::here::Machine;
use super::*;

const NO_PROCESS: u32 = u32::MAX;

struct Fixture {
    folder: tempfile::TempDir,
    name: String,
    running: Vec<Child>,
    listed: Listed,
}

#[derive(Default)]
struct Listed {
    processes: OnceCell<Vec<ListedProcess>>,
    selected: RefCell<BTreeMap<Vec<String>, BTreeSet<u32>>>,
}

struct Seen<'a> {
    machine: ThisMachine,
    listed: &'a Listed,
    jobs: BTreeMap<u32, &'static str>,
}

impl Machine for Seen<'_> {
    fn processes(&self) -> anyhow::Result<Vec<ListedProcess>> {
        if let Some(processes) = self.listed.processes.get() {
            return Ok(processes.clone());
        }
        let processes = self.machine.processes()?;
        Ok(self.listed.processes.get_or_init(|| processes).clone())
    }

    fn selected(&self, words: &[String]) -> anyhow::Result<BTreeSet<u32>> {
        if let Some(selected) = self.listed.selected.borrow().get(words) {
            return Ok(selected.clone());
        }
        let selected = self.machine.selected(words)?;
        let mut all = self.listed.selected.borrow_mut();
        Ok(all.entry(words.to_vec()).or_insert(selected).clone())
    }

    fn folders(&self, processes: &BTreeSet<u32>) -> BTreeMap<u32, PathBuf> {
        self.machine.folders(processes)
    }

    fn service_of(&self, process: u32) -> Option<JobName> {
        self.jobs
            .get(&process)
            .map(|name| JobName::new(*name).unwrap())
    }
}

impl Fixture {
    fn new() -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        for checkout in ["mine", "theirs"] {
            std::fs::create_dir_all(folder.path().join(checkout).join(".git/refs")).unwrap();
        }
        std::fs::create_dir(folder.path().join("nowhere")).unwrap();
        let name = folder.path().file_name().unwrap().to_string_lossy();
        Fixture {
            name: format!("server{}", name.replace('.', "")),
            folder,
            running: Vec::new(),
            listed: Listed::default(),
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn runs(&mut self, child: Child) {
        self.running.push(child);
        self.listed = Listed::default();
    }

    fn starts_in(&mut self, folder: &str) -> u32 {
        let mut child = Command::new("sh")
            .args(["-c", "echo; read -r _", &self.name])
            .current_dir(self.at(folder))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        let id = child.id();
        self.runs(child);
        id
    }

    fn starts_an_app_with_a_child_of_its_name(&mut self) -> (u32, u32) {
        let mut app = Command::new("sh")
            .args(["-c", "sh -c 'echo $$; read -r _' \"$NAME\"; true"])
            .env("NAME", &self.name)
            .current_dir(self.at("mine"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = String::new();
        BufReader::new(app.stdout.as_mut().unwrap())
            .read_line(&mut child)
            .unwrap();
        let id = app.id();
        self.runs(app);
        (id, child.trim().parse().unwrap())
    }

    fn session(&self, command: &str) -> Session {
        Session {
            system: System::Linux,
            app: None,
            app_program: None,
            asker: NO_PROCESS,
            shell: String::from("/bin/bash"),
            command: command.to_owned(),
            folder: self.at("mine"),
            checkouts: vec![self.at("mine")],
            job_prefix: Some(String::from("wf-0a1b2c3d-")),
            factory: String::from("factory"),
        }
    }

    fn judges(&self, session: &Session) -> Option<Advice> {
        self.judges_with_jobs(session, BTreeMap::new())
    }

    fn judges_with_jobs(
        &self,
        session: &Session,
        jobs: BTreeMap<u32, &'static str>,
    ) -> Option<Advice> {
        let ran = everything_ran_from(&session.command, &session.folder);
        let kills = kills_here(&ran, session.system);
        let machine = Seen {
            machine: ThisMachine {
                system: System::Linux,
                limit: Duration::from_secs(60),
            },
            listed: &self.listed,
            jobs,
        };
        let found = judged(&kills, session, &machine).unwrap()?;
        assert_eq!(found.answer, Answer::Refuse);
        Some(found.advice)
    }

    fn says(&self, command: &str) -> Option<Advice> {
        let command = command
            .replace("NAME", &self.name)
            .replace("REST", &self.name[1..]);
        self.judges(&self.session(&command))
    }

    fn refuses(&self, command: &str) -> Advice {
        self.says(command)
            .unwrap_or_else(|| panic!("{command} was let through"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for child in &mut self.running {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn a_pattern_no_process_holds_yet_is_refused_as_the_calls_own_shell_will_hold_it() {
    let fixture = Fixture::new();
    for command in [
        "pkill -f NAME",
        "pkill -9 -fi NAME",
        "pkill --full --signal KILL NAME",
        "pkill NAME -f",
        "sudo pkill -f NAME",
        "true; bash -c 'pkill -f NAME'",
        "kill $(pgrep -f NAME)",
        "kill -9 `pgrep -f NAME`",
        "p=$(pgrep -f NAME); kill $p",
        "pgrep -f NAME | xargs kill -9",
        "kill $(pgrep -fl NAME)",
        "kill $(pgrep --list-name -w -d ' ' -f NAME)",
        "pgrep -fa NAME | xargs kill",
        "kill $(pgrep -v -f '[s]REST')",
        "kill $(pgrep --inverse -f '[s]REST')",
        "kill $(pgrep -v -P 1 -f NAME)",
        "pkill --inverse -f '[s]REST'",
        "pkill -n -f NAME",
        "pkill -x bash",
        "killall bash",
    ] {
        let advice = fixture.refuses(command);
        let shell = "the shell that will run this call";
        assert!(advice.reason.contains(shell), "{command}: {advice:?}");
    }
    let advice = fixture.refuses("pkill -f NAME");
    assert!(
        advice.instead.contains("matches no process") && advice.instead.contains("-A"),
        "{advice:?}"
    );
}

#[test]
fn a_call_whose_own_shell_does_not_match_and_that_hits_nothing_else_passes() {
    let fixture = Fixture::new();
    for command in [
        "pkill -A -f NAME",
        "kill $(pgrep -Af NAME)",
        "kill $(pgrep -Afl NAME)",
        "kill $(pgrep --quiet -f NAME)",
        "kill $(pgrep -v -n -f NAME)",
        "kill $(pgrep -9 -f NAME)",
        "pkill -v -f NAME",
        "pkill -l -f NAME",
        "pkill -f '[s]REST'",
        "pkill -f '^NAME'",
        "pkill -x NAME",
        "pkill NAME",
        "killall NAME",
        "pkill -f NAME other",
        "pkill --no-such-flag -f NAME",
        "pkill -f \"$PWD/NAME\"",
    ] {
        assert_eq!(fixture.says(command), None, "{command}");
    }
}

#[test]
fn only_the_match_in_this_checkout_is_offered_to_be_killed_by_id() {
    let mut fixture = Fixture::new();
    std::fs::create_dir(fixture.at(".git")).unwrap();
    let mine = fixture.starts_in("mine");
    let theirs = fixture.starts_in("theirs");
    let stray = fixture.starts_in("nowhere");
    for command in [
        "pkill -9 -f NAME",
        "pkill -9 -A -f NAME",
        "kill -9 $(pgrep -A -f NAME)",
    ] {
        let advice = fixture.refuses(command);
        assert_eq!(
            advice.instead.lines().next(),
            Some(&*format!("To kill this session's own, run: kill -9 {mine}")),
            "{command}"
        );
        for (id, folder, what) in [
            (mine, "mine", "this session's own"),
            (theirs, "theirs", "another checkout"),
            (stray, "nowhere", "in no checkout"),
        ] {
            let line = advice
                .reason
                .lines()
                .find(|line| line.starts_with(&format!("- {id} ")));
            let line = line.unwrap_or_else(|| panic!("{id}: {advice:?}"));
            let folder = fixture.at(folder).display().to_string();
            for told in [folder.as_str(), what, "sh -c echo; read -r _"] {
                assert!(line.contains(told), "{told}: {line}");
            }
        }
    }
}

#[test]
fn with_its_ancestors_left_out_a_pattern_that_hits_only_this_checkout_passes() {
    let mut fixture = Fixture::new();
    let mine = fixture.starts_in("mine");
    assert_eq!(fixture.says("pkill -A -f NAME"), None);
    assert_eq!(fixture.says(&format!("kill -9 {mine}")), None);
    assert!(
        fixture
            .refuses("pkill -f NAME")
            .instead
            .contains(&format!("kill {mine}"))
    );
    assert_eq!(fixture.says("pkill -o -f NAME"), None);
}

#[test]
fn an_id_is_judged_as_a_match_is() {
    let mut fixture = Fixture::new();
    let theirs = fixture.starts_in("theirs");
    let advice = fixture.refuses(&format!("kill {theirs}"));
    assert!(advice.reason.contains(&format!("- {theirs} ")));
    assert!(advice.instead.contains("matches no process"), "{advice:?}");
    assert_eq!(fixture.says(&format!("kill -0 {theirs}")), None);
}

#[test]
fn a_service_inside_the_askers_own_job_is_spared_and_the_job_itself_is_not() {
    let mut fixture = Fixture::new();
    let target = fixture.starts_in("mine");
    let own = "wf-0a1b2c3d-7";
    let session = fixture.session(&format!("kill {target}"));
    let judged = |service| {
        let services = BTreeMap::from([(session.asker, own), (target, service)]);
        fixture.judges_with_jobs(&session, services)
    };
    assert_eq!(judged(own), None);
    let refused = judged("wf-keeper-12345678").unwrap();
    assert!(
        refused.reason.contains(&format!("- {target} ")),
        "{refused:?}"
    );
}

#[test]
fn an_inverted_selection_hits_what_does_not_match() {
    let mut fixture = Fixture::new();
    let app = fixture.starts_in("mine");
    let reason = |command: &str| {
        let command = command
            .replace("NAME", &fixture.name)
            .replace("REST", &fixture.name[1..]);
        let session = Session {
            app: Some(app),
            ..fixture.session(&command)
        };
        let advice = fixture.judges(&session);
        advice.map_or_else(String::new, |advice| advice.reason)
    };
    let the_app = "the agent app this session runs in";
    let shell = "the shell that will run this call";
    for (command, hits_the_app, hits_the_shell) in [
        ("kill $(pgrep -v -f NAME)", false, false),
        ("kill $(pgrep -v -f NAME-of-none)", true, false),
        ("pgrep -v -f '[s]REST-of-none' | xargs kill", true, true),
        ("kill $(pgrep -A -v -f '[s]REST-of-none')", true, false),
    ] {
        let reason = reason(command);
        assert_eq!(reason.contains(the_app), hits_the_app, "{command}");
        assert_eq!(reason.contains(shell), hits_the_shell, "{command}");
    }
}

#[test]
fn on_a_mac_the_calls_own_shell_is_left_out_unless_ancestors_are_asked_for() {
    let fixture = Fixture::new();
    let machine = MacWhereOnlyTheAskerRuns::default();
    let on_a_mac = |command: &str| {
        let session = Session {
            system: System::MacOs,
            ..fixture.session(&command.replace("NAME", &fixture.name))
        };
        let ran = everything_ran_from(&session.command, &session.folder);
        let kills = kills_here(&ran, session.system);
        assert!(!kills.is_empty(), "{command}");
        judged(&kills, &session, &machine).unwrap()
    };
    for passes in [
        "pkill -f NAME",
        "pkill -u me -f NAME",
        "kill $(pgrep -fl NAME)",
        "kill $(pgrep -a -v -f NAME)",
    ] {
        assert_eq!(on_a_mac(passes), None, "{passes}");
    }
    for refused in [
        "pkill -a -f NAME",
        "killall bash",
        "kill $(pgrep -v -f NAME)",
    ] {
        assert!(on_a_mac(refused).is_some(), "{refused}");
    }
    for narrowed in ["pkill -a -u me -f NAME", "killall -u me bash"] {
        assert!(on_a_mac(narrowed).is_some(), "{narrowed}");
        assert_eq!(
            machine.asked.borrow().last().unwrap(),
            &["-a", "-u", "me"],
            "{narrowed}"
        );
    }
    let session = fixture.session("kill $(pgrep -q -f NAME)");
    let ran = everything_ran_from(&session.command, &session.folder);
    assert_eq!(kills_here(&ran, System::MacOs), []);
}

#[derive(Default)]
struct MacWhereOnlyTheAskerRuns {
    asked: RefCell<Vec<Vec<String>>>,
}

impl Machine for MacWhereOnlyTheAskerRuns {
    fn processes(&self) -> anyhow::Result<Vec<ListedProcess>> {
        Ok(Vec::new())
    }

    fn selected(&self, words: &[String]) -> anyhow::Result<BTreeSet<u32>> {
        self.asked.borrow_mut().push(words.to_vec());
        let takes_in_ancestors = words.iter().any(|word| word == "-a");
        Ok(takes_in_ancestors
            .then_some(NO_PROCESS)
            .into_iter()
            .collect())
    }

    fn folders(&self, _: &BTreeSet<u32>) -> BTreeMap<u32, PathBuf> {
        BTreeMap::new()
    }

    fn service_of(&self, _: u32) -> Option<JobName> {
        None
    }
}

#[test]
fn the_agent_app_what_it_runs_under_and_another_session_are_never_offered() {
    let mut fixture = Fixture::new();
    let app = fixture.starts_in("mine");
    let of_the_session = Session {
        app: Some(app),
        ..fixture.session(&format!("kill {app} {}", std::process::id()))
    };
    let advice = fixture.judges(&of_the_session).unwrap();
    assert!(advice.reason.contains("the agent app this session runs in"));
    assert!(
        advice
            .reason
            .contains("what the agent app of this session runs under")
    );
    assert!(advice.instead.contains("matches no process"), "{advice:?}");

    let another = Session {
        app_program: Some("sh"),
        ..fixture.session(&format!("kill {app}"))
    };
    let advice = fixture.judges(&another).unwrap();
    assert!(advice.reason.contains("part of another agent session"));
}

#[test]
fn an_agent_this_session_started_is_its_own_to_kill() {
    let mut fixture = Fixture::new();
    let (app, child) = fixture.starts_an_app_with_a_child_of_its_name();
    let judged = |command: &str| {
        let session = Session {
            app: Some(app),
            app_program: Some("sh"),
            ..fixture.session(command)
        };
        fixture.judges(&session)
    };
    assert_eq!(judged(&format!("kill {child}")), None);
    let advice = judged(&format!("pkill -f {}", fixture.name)).unwrap();
    assert!(
        advice.instead.contains(&format!("run: kill {child}")),
        "{advice:?}"
    );
}

#[test]
fn a_job_is_refused_with_the_command_that_stops_it_when_it_is_this_factorys_and_here() {
    let mut fixture = Fixture::new();
    let mine = fixture.starts_in("mine");
    let theirs = fixture.starts_in("theirs");
    let judged = |id: u32, job| {
        let session = fixture.session(&format!("kill {id}"));
        fixture.judges_with_jobs(&session, BTreeMap::from([(id, job)]))
    };
    let stop = "factory job stop 7";
    let own = judged(mine, "wf-0a1b2c3d-7").unwrap();
    assert!(own.instead.contains(stop), "{own:?}");
    for (id, job) in [
        (mine, "wf-keeper-0a1b2c3d"),
        (mine, "wf-4d3c2b1a-7"),
        (theirs, "wf-0a1b2c3d-7"),
    ] {
        let advice = judged(id, job).unwrap();
        assert!(advice.reason.contains(job), "{advice:?}");
        assert!(!advice.instead.contains("job stop"), "{advice:?}");
    }
    assert_eq!(judged(mine, "a-service-of-the-persons"), None);

    let session = Session {
        asker: theirs,
        ..fixture.session(&format!("kill {mine}"))
    };
    let both_in_the_lanes_job =
        BTreeMap::from([(mine, "wf-0a1b2c3d-7"), (theirs, "wf-0a1b2c3d-7")]);
    assert_eq!(
        fixture.judges_with_jobs(&session, both_in_the_lanes_job),
        None
    );
}

#[test]
fn over_ssh_only_a_match_with_the_shell_ssh_starts_is_refused() {
    let refuses = |command: &str| {
        let ran = everything_ran(&pipelines(command), Variables::new());
        kills_over_ssh(&ran)
            .iter()
            .any(|kill| judged_over_ssh(kill).is_some())
    };
    for command in [
        "ssh host pkill -f abc",
        "ssh -p 22 host \"pkill -9 -f 'abc'\"",
        "ssh host 'cd a && kill $(pgrep -f abc)'",
        "ssh host 'kill $(pgrep -fl abc)'",
        "ssh host 'kill $(pgrep -v node)'",
    ] {
        assert!(refuses(command), "{command}");
    }
    for command in [
        "ssh host pkill -A -f abc",
        "ssh host 'kill $(pgrep -v -f abc)'",
        "ssh host 'kill $(pgrep -A -v node)'",
        "ssh abc \"pkill -f '[a]bc'\"",
        "ssh host pkill node",
        "ssh host kill 4242",
        "ssh host <<'EOF'\npkill -f abc\nEOF",
        "ssh host echo pkill -f abc",
    ] {
        assert!(!refuses(command), "{command}");
    }
}

#[test]
fn a_long_name_given_to_killall_does_not_hit_one_that_only_begins_alike() {
    let fixture = Fixture::new();
    let long = "a-server-with-a-long-name";
    let program = fixture.at("theirs").join(long);
    std::fs::copy("/bin/sleep", &program).unwrap();
    let mut child = os_starts(&program);
    let listed = |command: &str| fixture.says(command);
    let whole = listed(&format!("killall {long}"));
    let alike = listed("killall a-server-with-a-long-shot");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(whole.is_some());
    assert_eq!(alike, None);
}

fn os_starts(program: &Path) -> Child {
    let mut child = loop {
        match Command::new(program)
            .arg("600")
            .current_dir(program.parent().unwrap())
            .spawn()
        {
            Ok(child) => break child,
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ExecutableFileBusy),
        }
    };
    assert!(child.try_wait().unwrap().is_none());
    child
}
