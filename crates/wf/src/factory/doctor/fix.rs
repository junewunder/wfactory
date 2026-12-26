use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

use serde::{Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Fix {
    Run(Command),
    ByHand(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumIter)]
pub(super) enum OwnCommand {
    LookAgain,
    WriteTheServer,
    MoveTheRunBack,
    MoveTheRunToThisBuild,
    RestoreABackup,
    TryTheScriptTools,
    PinWf,
}

impl OwnCommand {
    pub(super) fn words(self) -> &'static [&'static str] {
        match self {
            OwnCommand::LookAgain => &["doctor"],
            OwnCommand::WriteTheServer => &["mcp", "--install"],
            OwnCommand::MoveTheRunBack => &["up", "--back"],
            OwnCommand::MoveTheRunToThisBuild => &["up"],
            OwnCommand::RestoreABackup => &["restore", "BACKUP", "--replace"],
            OwnCommand::TryTheScriptTools => &["try-tools"],
            OwnCommand::PinWf => &["write-launcher", "SHA256SUMS"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, strum::EnumIter)]
pub(super) enum Command {
    Own(Vec<String>),
    MakeARepository,
    RestoreFile {
        top: PathBuf,
        file: String,
    },
    Pull {
        top: PathBuf,
        remote: String,
        branch: String,
    },
    MoveAside {
        from: PathBuf,
        to: PathBuf,
        then: Option<Vec<String>>,
    },
    MoveIntoANewFolder {
        files: Vec<PathBuf>,
        folder: PathBuf,
    },
    InstallWf {
        install: String,
    },
    LetTheOwnerWrite(PathBuf),
    GiveTo {
        user: u32,
        path: PathBuf,
    },
    MakeFor {
        user: u32,
        folder: PathBuf,
    },
    MakeRunnable(PathBuf),
    InstallProgram {
        with: PackageManager,
        as_root: bool,
        program: String,
    },
    KeepTheUsersManagerRunning,
    SignInToGitHub {
        host: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, strum::EnumIter)]
pub(super) enum PackageManager {
    #[default]
    Dnf,
    AptGet,
    Pacman,
    Zypper,
    Apk,
    Brew,
}

impl PackageManager {
    pub(super) fn program(self) -> &'static str {
        match self {
            PackageManager::Dnf => "dnf",
            PackageManager::AptGet => "apt-get",
            PackageManager::Pacman => "pacman",
            PackageManager::Zypper => "zypper",
            PackageManager::Apk => "apk",
            PackageManager::Brew => "brew",
        }
    }

    fn installs(self, program: &str) -> [String; 3] {
        let (verb, package) = match self {
            PackageManager::Dnf => ("install", format!("*/bin/{program}")),
            PackageManager::Apk => ("add", format!("cmd:{program}")),
            PackageManager::Pacman => ("-S", program.to_owned()),
            PackageManager::AptGet | PackageManager::Zypper | PackageManager::Brew => {
                ("install", program.to_owned())
            }
        };
        [self.program().to_owned(), verb.to_owned(), package]
    }
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

impl Command {
    pub(super) fn steps(&self) -> Vec<Vec<String>> {
        let one = match self {
            Command::Own(own) => own.clone(),
            Command::MakeARepository => words(&["git", "init"]),
            Command::RestoreFile { top, file } => {
                words(&["git", "-C", &text(top), "restore", "--", file])
            }
            Command::Pull {
                top,
                remote,
                branch,
            } => words(&["git", "-C", &text(top), "pull", remote, branch]),
            Command::MoveAside { from, to, then } => {
                let moved = words(&["mv", "--", &text(from), &text(to)]);
                return std::iter::once(moved).chain(then.clone()).collect();
            }
            Command::MoveIntoANewFolder { files, folder } => {
                let files = files.iter().map(|file| text(file));
                let moved = words(&["mv", "--"]).into_iter().chain(files);
                return vec![
                    words(&["mkdir", "--", &text(folder)]),
                    moved.chain([text(folder)]).collect(),
                ];
            }
            Command::InstallWf { install } => {
                install.split_whitespace().map(str::to_owned).collect()
            }
            Command::LetTheOwnerWrite(path) => words(&["chmod", "u+rwX", &text(path)]),
            Command::GiveTo { user, path } => {
                words(&["sudo", "chown", "-R", &user.to_string(), &text(path)])
            }
            Command::MakeFor { user, folder } => words(&[
                "sudo",
                "install",
                "-d",
                "-o",
                &user.to_string(),
                "--",
                &text(folder),
            ]),
            Command::MakeRunnable(path) => words(&["chmod", "+x", &text(path)]),
            Command::InstallProgram {
                with,
                as_root,
                program,
            } => {
                let needs_sudo = !as_root && *with != PackageManager::Brew;
                let sudo = needs_sudo.then(|| String::from("sudo"));
                sudo.into_iter().chain(with.installs(program)).collect()
            }
            Command::KeepTheUsersManagerRunning => words(&["loginctl", "enable-linger"]),
            Command::SignInToGitHub { host } => words(&["gh", "auth", "login", "--hostname", host]),
        };
        vec![one]
    }
}

impl Display for Command {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let steps: Vec<String> = self
            .steps()
            .iter()
            .map(|step| lane::shell_join(step))
            .collect();
        f.write_str(&steps.join(" && "))
    }
}

impl Serialize for Command {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
