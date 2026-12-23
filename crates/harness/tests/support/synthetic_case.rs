use super::{EDITED, World};

pub const SEALED: &str = "checks/greets.sh";
pub const READY_GATE: &str = "gate = [\"sh\", \"ready.sh\"]";
pub const NAMES_NOBODY: &str = "failed test: the greeting names nobody";
const READY: &str = "ready.sh";

pub fn adds_a_synthetic_case(world: &World, id: &str, gate: &str) {
    let cases = world.repo().join("cases");
    let folder = cases.join(id);
    for part in ["assignment", "base", "sealed/checks"] {
        std::fs::create_dir_all(folder.join(part)).unwrap();
    }
    std::fs::copy(
        world.freezes_an_issue(),
        folder.join("assignment/assignment.json"),
    )
    .unwrap();
    std::fs::write(
            folder.join("base").join(READY),
            format!(
                "echo ran >> '{}'\ngrep -q 'hello, ' {EDITED} && exit 0\necho '{NAMES_NOBODY}'\nexit 1\n",
                world.at("ready-ran").display()
            ),
        )
        .unwrap();
    std::fs::write(
        folder.join("sealed").join(SEALED),
        format!("grep -q 'hello, world' {EDITED} || exit 3\n"),
    )
    .unwrap();
    std::fs::write(
            cases.join(format!("{id}.toml")),
            format!(
                "title = \"Greet the world\"\nsynthetic = true\ngoal = \"synthetic:{id}\"\nsplit = \"development\"\n{gate}\n[sealed_check]\ncommand = [\"sh\", \"{SEALED}\"]\nfiles = [\"{SEALED}\"]\ntime_limit = \"1m\"\n"
            ),
        )
        .unwrap();
}
