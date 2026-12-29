//! What is v1's own. The chat has what an agent says in v1's shape, so here
//! that stays as it came.

mod initialize;
mod session;

pub(crate) use initialize::{method_id, params, read};
pub(crate) use session::{HAS_MODE, KEEPS_REFUSED, OPENS_WHOLE, OPTION_ID, Session, modes};
