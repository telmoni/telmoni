//! What is v2's own, which is in preview: how a turn ends, and what an agent
//! says of its tool calls, its questions and the agents it starts. The chat
//! draws, records and asks about those in v1's shape, so they are put in that
//! here. A change is the text it replaced and the text it put there, what a
//! terminal printed is what the call that shows it did, and what an agent it
//! started does is its own work.

mod calls;
mod initialize;
mod patch;
mod session;
mod started;
mod turn;

pub(crate) use initialize::{method_id, only_repeats, params, read};
pub(crate) use session::{
    HAS_MODE, KEEPS_REFUSED, OPENS_WHOLE, OPTION_ID, Session, modes, went_to_work,
};
pub(crate) use turn::Work;
