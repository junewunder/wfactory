use std::sync::Mutex;

use serde_json::Value;

use super::App;
use crate::output;

pub struct Reply {
    app: App,
    is_given: Mutex<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given {
    InTime,
    TooLate,
}

impl Reply {
    pub fn to(app: App) -> Reply {
        Reply {
            app,
            is_given: Mutex::new(false),
        }
    }

    pub fn give_once(&self, lines: &[Value]) -> Given {
        let Ok(mut is_given) = self.is_given.try_lock() else {
            return Given::TooLate;
        };
        if *is_given {
            return Given::TooLate;
        }
        if lines.is_empty() {
            self.app
                .reply_that_says_nothing()
                .iter()
                .for_each(output::hook_reply);
        }
        lines.iter().for_each(output::hook_reply);
        *is_given = true;
        Given::InTime
    }
}
