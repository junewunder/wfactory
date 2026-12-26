const RUN: &str = "run";
const RUN_IN_FULL: &str = "run-script";
const NPM_FLAGS_WITH_A_VALUE: [&str; 5] = ["--loglevel", "--prefix", "--workspace", "-C", "-w"];
const PNPM_FLAGS_WITH_A_VALUE: [&str; 10] = [
    "--dir",
    "--env-file",
    "--filter",
    "--filter-prod",
    "--loglevel",
    "--prefix",
    "--reporter",
    "--workspace-concurrency",
    "-C",
    "-F",
];
const YARN_FLAGS_WITH_A_VALUE: [&str; 1] = ["--cwd"];
const BUN_FLAGS_WITH_A_VALUE: [&str; 4] = ["--cwd", "--env-file", "--filter", "-F"];
const NPM_RUNS: [&str; 6] = ["restart", "start", "stop", "t", "test", "tst"];
const PNPM_OWN: [&str; 90] = [
    "access",
    "add",
    "adduser",
    "approve-builds",
    "audit",
    "bin",
    "bugs",
    "c",
    "cache",
    "cat-file",
    "cat-index",
    "ci",
    "config",
    "create",
    "dedupe",
    "deploy",
    "deprecate",
    "dist-tag",
    "dlx",
    "docs",
    "doctor",
    "edit",
    "env",
    "exec",
    "fetch",
    "find-hash",
    "get",
    "help",
    "i",
    "ignored-builds",
    "import",
    "info",
    "init",
    "install",
    "install-test",
    "it",
    "la",
    "licenses",
    "link",
    "list",
    "ll",
    "ln",
    "login",
    "logout",
    "ls",
    "m",
    "multi",
    "outdated",
    "owner",
    "pack",
    "patch",
    "patch-commit",
    "patch-remove",
    "ping",
    "pkg",
    "prefix",
    "profile",
    "prune",
    "publish",
    "rb",
    "rebuild",
    "recursive",
    "remove",
    "repo",
    "rm",
    "root",
    "s",
    "se",
    "search",
    "self-update",
    "server",
    "set",
    "setup",
    "star",
    "stars",
    "store",
    "team",
    "token",
    "un",
    "uninstall",
    "unlink",
    "unpublish",
    "up",
    "update",
    "upgrade",
    "v",
    "version",
    "view",
    "whoami",
    "why",
];
const YARN_OWN: [&str; 50] = [
    "access",
    "add",
    "audit",
    "autoclean",
    "bin",
    "cache",
    "config",
    "constraints",
    "create",
    "dedupe",
    "dlx",
    "exec",
    "explain",
    "generate-lock-entry",
    "global",
    "help",
    "import",
    "info",
    "init",
    "install",
    "licenses",
    "link",
    "list",
    "login",
    "logout",
    "node",
    "npm",
    "outdated",
    "owner",
    "pack",
    "patch",
    "patch-commit",
    "plugin",
    "policies",
    "prune",
    "publish",
    "rebuild",
    "remove",
    "search",
    "set",
    "tag",
    "team",
    "unlink",
    "unplug",
    "up",
    "upgrade",
    "upgrade-interactive",
    "why",
    "workspace",
    "workspaces",
];
const BUN_OWN: [&str; 29] = [
    "a",
    "add",
    "audit",
    "build",
    "c",
    "completions",
    "create",
    "discord",
    "exec",
    "help",
    "i",
    "info",
    "init",
    "install",
    "link",
    "outdated",
    "patch",
    "patch-commit",
    "pm",
    "publish",
    "remove",
    "repl",
    "rm",
    "test",
    "unlink",
    "update",
    "upgrade",
    "why",
    "x",
];

pub fn with_the_script_run_in_full(manager: &str, mut args: Vec<String>) -> Vec<String> {
    let Some(at) = first_word(&args, flags_with_a_value(manager)) else {
        return args;
    };
    let word = args[at].as_str();
    let is_a_script = match manager {
        "npm" => NPM_RUNS.contains(&word),
        "pnpm" => !PNPM_OWN.contains(&word),
        "yarn" => !YARN_OWN.contains(&word),
        "bun" => !BUN_OWN.contains(&word),
        _ => return args,
    };
    if word == RUN {
        return args;
    }
    if word == RUN_IN_FULL {
        args[at] = RUN.to_owned();
    } else if is_a_script {
        if matches!(manager, "npm" | "pnpm") && matches!(word, "t" | "tst") {
            args[at] = String::from("test");
        }
        args.insert(at, RUN.to_owned());
    }
    args
}

fn flags_with_a_value(manager: &str) -> &'static [&'static str] {
    match manager {
        "npm" => &NPM_FLAGS_WITH_A_VALUE,
        "pnpm" => &PNPM_FLAGS_WITH_A_VALUE,
        "yarn" => &YARN_FLAGS_WITH_A_VALUE,
        "bun" => &BUN_FLAGS_WITH_A_VALUE,
        _ => &[],
    }
}

fn first_word(args: &[String], flags_with_a_value: &[&str]) -> Option<usize> {
    let mut follows_a_flag_with_a_value = false;
    args.iter().position(|arg| {
        let is_a_value = std::mem::replace(
            &mut follows_a_flag_with_a_value,
            flags_with_a_value.contains(&arg.as_str()),
        );
        !is_a_value && !arg.starts_with('-')
    })
}
