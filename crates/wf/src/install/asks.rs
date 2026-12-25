use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Asks {
    pub app: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen_in_version: Option<&'static str>,
    pub first: &'static str,
    pub after_a_no: &'static str,
    pub when_the_hooks_change: &'static str,
    pub headless: &'static str,
    pub new_worktree: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown_by: Option<ShownBy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ShownBy {
    pub command: &'static str,
    pub says: &'static str,
}

pub(crate) const CLAUDE_CODE: Asks = Asks {
    app: "Claude Code",
    seen_in_version: Some("2.1.358"),
    first: "At the first start in the repository it asks whether to trust the folder, and runs no hook before a yes. Then it asks whether to use the server wf. Dismissing that question with Esc counts as a no, and it is not asked again by itself",
    after_a_no: "Approve or reconnect the server wf under /mcp; if it is rejected or not listed there, run `claude mcp reset-project-choices` in this checkout and start a new session, which asks again",
    when_the_hooks_change: "It asks nothing again: changed hooks run in the next session",
    headless: "It asks nothing: the hooks run and the server starts, also in a folder nobody trusted, unless the person said no to the server before",
    new_worktree: "The answers given in the main checkout count there too, a no included",
    shown_by: Some(ShownBy {
        command: "claude mcp list",
        says: "it lists wf as pending while the question is open, and leaves wf out after a no",
    }),
};

pub(super) const CODEX: Asks = Asks {
    app: "Codex",
    seen_in_version: Some("0.180.0"),
    first: "At the first start in the repository it asks whether to trust the folder, and reads none of the project's .codex files before a yes. Then it asks for a review of wf's hooks, and passes over each hook that is not trusted",
    after_a_no: "Start codex here again: it asks again about a folder that was not trusted and about hooks that were skipped, and `/hooks` in a session shows them for review at any time. A folder saved as untrusted opens restricted without the question, until its trust_level in your own Codex settings is changed",
    when_the_hooks_change: "It asks for the review again whenever the text of wf's hooks in .codex/hooks.json changes, and passes over the changed hooks until then",
    headless: "By its documentation it asks nothing, reads the project's files only if the folder is trusted already, and passes over hooks that nobody reviewed",
    new_worktree: "The answers given in the main checkout count there too, and the hooks it runs there are those in the main checkout's .codex/hooks.json",
    shown_by: Some(ShownBy {
        command: "codex mcp list",
        says: "it lists wf once the folder is trusted, if the install wrote the server for Codex too; for the hooks, look under `/hooks` in a session",
    }),
};

pub(super) const CURSOR: Asks = Asks {
    app: "Cursor",
    seen_in_version: None,
    first: "Unknown: nobody has tried what it asks before it starts a project's server or runs a project's hooks",
    after_a_no: "Unknown: look for the server wf in Cursor's settings",
    when_the_hooks_change: "Unknown",
    headless: "Unknown",
    new_worktree: "Unknown",
    shown_by: None,
};

pub(super) const OPENCODE: Asks = Asks {
    app: "OpenCode",
    seen_in_version: Some("1.19.6"),
    first: "It asks nothing: it starts the server of a project's file by itself",
    after_a_no: "There is no question to answer again. If the server is off, look for an enabled that is false in its entry",
    when_the_hooks_change: "wf writes no hooks for it",
    headless: "Unknown: nobody has tried it",
    new_worktree: "Nothing differs, since it asks nothing",
    shown_by: Some(ShownBy {
        command: "opencode mcp list",
        says: "it starts wf and says whether that worked",
    }),
};

pub(super) const GEMINI: Asks = Asks {
    app: "Gemini CLI",
    seen_in_version: Some("0.74.1"),
    first: "At the first start in a folder it asks whether to trust it, and uses none of the project's settings, servers and hooks before a yes",
    after_a_no: "Type `/permissions trust` in a session in this folder: it does not ask again by itself",
    when_the_hooks_change: "It asks no question again: it shows a warning that names a hook that is new or changed, and runs it",
    headless: "It asks nothing, and in a folder that is not trusted it ends with an error",
    new_worktree: "It asks again, since it trusts each folder by its path, unless a folder above the worktree is trusted",
    shown_by: Some(ShownBy {
        command: "gemini mcp list",
        says: "it lists wf as disabled while the folder is not trusted",
    }),
};

impl Asks {
    pub(super) fn part(&self) -> String {
        let Asks {
            app,
            first,
            after_a_no,
            when_the_hooks_change,
            headless,
            new_worktree,
            ..
        } = self;
        let seen = match self.seen_in_version {
            Some(version) => format!("tried in version {version}"),
            None => String::from("not tried in any version"),
        };
        let shown = match self.shown_by {
            Some(ShownBy { command, says }) => format!("run `{command}` here: {says}"),
            None => String::from("Unknown: no command of its own has been tried"),
        };
        format!(
            "\nWhat {app} asks you before the harness works ({seen}):\n  First: {first}\n  After a no: {after_a_no}\n  When the hooks change: {when_the_hooks_change}\n  Headless sessions: {headless}\n  A new worktree: {new_worktree}\n  To see the result: {shown}\n"
        )
    }
}
