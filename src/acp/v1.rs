//! What is v1's own: how a connection starts, and how an agent tells of its
//! session.

mod initialize;
mod session;

pub(crate) use initialize::{method_id, params, read};
pub(crate) use session::{HAS_MODE, KEEPS_REFUSED, OPENS_WHOLE, OPTION_ID, Session, modes};
