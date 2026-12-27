#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SubmitOutcome {
    #[value(help = "The work is done")]
    Done,
    #[value(help = "It cannot be done")]
    Cant,
    #[value(help = "The operator must decide something first")]
    Needs,
    #[value(help = "Try it again later")]
    HandsBack,
    #[value(help = "A review: the work is right as it is")]
    Pass,
    #[value(help = "A review: the work needs the findings fixed before it lands")]
    Fix,
    #[value(
        help = "A review: the design is wrong, so the work starts over; only where the review offers it"
    )]
    AnotherApproach,
}

impl SubmitOutcome {
    pub fn submitted(self) -> lane::Submitted {
        match self {
            SubmitOutcome::Done => lane::Submitted::Done,
            SubmitOutcome::Cant => lane::Submitted::Cant,
            SubmitOutcome::Needs => lane::Submitted::Needs,
            SubmitOutcome::HandsBack => lane::Submitted::HandsBack,
            SubmitOutcome::Pass => lane::Submitted::Pass,
            SubmitOutcome::Fix => lane::Submitted::Fix,
            SubmitOutcome::AnotherApproach => lane::Submitted::AnotherApproach,
        }
    }
}
