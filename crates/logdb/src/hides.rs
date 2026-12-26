use serde_json::{Map, Value};

const ARGS: &str = "args";
const WHERE_ARGS_RAN: &str = "dir";
const GIVE_A_REASON: [&str; 2] = ["error", "why"];

#[derive(Debug, Clone, Copy)]
pub struct Hides {
    pub in_a_call: fn(&str) -> String,
    pub in_a_reason: fn(&str) -> String,
}

impl Hides {
    pub(crate) fn hide_in(self, fields: &mut Map<String, Value>) {
        let ran_in = fields.contains_key(ARGS).then_some(WHERE_ARGS_RAN);
        let of_a_call = std::iter::once(ARGS).chain(ran_in);
        let each = of_a_call
            .map(|field| (field, self.in_a_call))
            .chain(GIVE_A_REASON.map(|field| (field, self.in_a_reason)));
        for (field, hide) in each {
            if let Some(Value::String(text)) = fields.get_mut(field) {
                *text = hide(text);
            }
        }
    }
}
