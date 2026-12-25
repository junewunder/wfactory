use serde_json::Value;

use super::Call;

pub struct Words {
    pub wfs_tools_begin: Option<&'static str>,
    pub tools: &'static [(&'static str, &'static str)],
    pub inputs: &'static [InputNamed],
}

pub struct InputNamed {
    pub of_tools: &'static [&'static str],
    pub here: &'static str,
    pub there: &'static str,
}

pub const NAMES_ONE_FILE: &[&str] = &["Read", "Write", "Edit"];
pub const SHELL: &str = "Bash";

impl Words {
    pub fn put(&self, mut call: Call) -> Call {
        if let Some(tool) = self
            .wfs_tools_begin
            .and_then(|begin| call.tool.strip_prefix(begin))
        {
            call.tool = lane::served_name(tool);
        }
        if let Some((_, there)) = self.tools.iter().find(|(here, _)| *here == call.tool) {
            (*there).clone_into(&mut call.tool);
        }
        for InputNamed {
            of_tools,
            here,
            there,
        } in self.inputs
        {
            if !of_tools.contains(&call.tool.as_str()) {
                continue;
            }
            let Some(fields) = call.input.as_object_mut() else {
                continue;
            };
            if !fields.contains_key(*there)
                && let Some(value) = fields.remove(*here)
            {
                fields.insert((*there).to_owned(), value);
            }
        }
        call
    }
}

pub fn folder_of_the_shell<'a>(call: &'a Call, named: &str) -> Option<&'a str> {
    (call.tool == SHELL)
        .then(|| call.input.get(named).and_then(Value::as_str))
        .flatten()
        .filter(|folder| !folder.is_empty())
}
