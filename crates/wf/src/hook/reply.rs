use std::sync::Mutex;

use serde_json::Value;

use super::App;
use crate::output;

pub struct Reply {
    app: App,
    is_given: Mutex<bool>,
}

impl Reply {
    pub fn to(app: App) -> Reply {
        Reply {
            app,
            is_given: Mutex::new(false),
        }
    }

    pub fn give_once(&self, reply: Option<Value>) {
        let Ok(mut is_given) = self.is_given.try_lock() else {
            return;
        };
        if *is_given {
            return;
        }
        if let Some(reply) = reply.or_else(|| self.app.reply_that_says_nothing()) {
            output::hook_reply(&reply);
        }
        *is_given = true;
    }
}
