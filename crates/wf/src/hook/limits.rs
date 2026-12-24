use jiff::SignedDuration;

use super::Moment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub session_starts: SignedDuration,
    pub prompt_sent: SignedDuration,
    pub before_tool: SignedDuration,
    pub after_tool: SignedDuration,
    pub stops: SignedDuration,
    pub session_ends: SignedDuration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            session_starts: SignedDuration::from_secs(5),
            prompt_sent: SignedDuration::from_secs(2),
            before_tool: SignedDuration::from_millis(500),
            after_tool: SignedDuration::from_millis(500),
            stops: SignedDuration::from_secs(5),
            session_ends: SignedDuration::from_secs(1),
        }
    }
}

impl Limits {
    pub(crate) fn each(&self) -> [(&'static str, SignedDuration); 6] {
        let Limits {
            session_starts,
            prompt_sent,
            before_tool,
            after_tool,
            stops,
            session_ends,
        } = *self;
        [
            ("session_starts", session_starts),
            ("prompt_sent", prompt_sent),
            ("before_tool", before_tool),
            ("after_tool", after_tool),
            ("stops", stops),
            ("session_ends", session_ends),
        ]
    }

    pub(crate) fn at(&self, moment: &Moment) -> SignedDuration {
        match moment {
            Moment::SessionStarts(_) => self.session_starts,
            Moment::PromptSent { .. } => self.prompt_sent,
            Moment::BeforeTool(_) => self.before_tool,
            Moment::AfterTool { .. } => self.after_tool,
            Moment::Stops { .. } => self.stops,
            Moment::SessionEnds => self.session_ends,
        }
    }
}
