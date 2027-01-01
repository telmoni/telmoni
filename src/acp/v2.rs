//! What is v2's own, which is in preview: how a turn ends, and how an agent
//! tells of its tool calls, its questions, what it has going on in the
//! background and the agents it starts. A chat is told of all that as of any
//! agent's: a patch is what it changes in each file, and what a terminal
//! printed is what the call that shows it did.

mod calls;
mod initialize;
mod patch;
mod session;
mod subagent;
mod turn;

pub(crate) use initialize::{method_id, only_repeats, params, read};
pub(crate) use session::{
    HAS_MODE, KEEPS_REFUSED, OPENS_WHOLE, OPTION_ID, Session, modes, went_to_work,
};
pub(crate) use turn::Work;
