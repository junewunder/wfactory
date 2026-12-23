pub const ON: &str = "on";

pub fn asked_for_by(variable: &str) -> bool {
    cfg!(debug_assertions) && std::env::var_os(variable).is_some_and(|value| value == ON)
}
