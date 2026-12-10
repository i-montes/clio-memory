//! The setup's questions, each with a fixed id: `setup --pending` lists the ones never answered
//! and `setup --ask` asks them (`clio update` calls both). A new question is a new entry.

use std::path::Path;

use clio_memory::cloud::{self, Answer};
use clio_memory::setup::agents::Env;

use crate::{cloud_flow, setup_flow};

pub struct Question {
    pub id: &'static str,
    /// Never answered. State that cannot be read is not pending: nothing is asked over it.
    pub pending: fn(&Path) -> bool,
    pub ask: fn(&mut dyn setup_flow::Screen, &Env),
}

pub const QUESTIONS: &[Question] = &[Question {
    id: "memory.cloud",
    pending: |data| matches!(cloud::load(data), Ok(Answer::Unasked)),
    ask: |screen, env| cloud_flow::offer(screen, env, true),
}];

/// The ids of the pending questions, in registry order.
pub fn pending(data: &Path) -> Vec<&'static str> {
    QUESTIONS
        .iter()
        .filter(|q| (q.pending)(data))
        .map(|q| q.id)
        .collect()
}

/// Each pending question's `ask`, in order and once each; the caller checked there is a terminal.
pub fn ask(screen: &mut dyn setup_flow::Screen, env: &Env) {
    for q in QUESTIONS.iter().filter(|q| (q.pending)(&env.data)) {
        (q.ask)(screen, env);
    }
}
