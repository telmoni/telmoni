//! Signing a person in from a terminal, RFC 8628's device flow: the CLI shows
//! a code, the person confirms it in a browser signed in to the platform, and
//! the CLI polls until they answer. Nothing listens here and no browser has to
//! reach this machine, so it works over SSH and in containers.

use std::future::Future;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use tracing::debug;

use crate::client::{self, DeviceStart, Poll, Token};
use crate::transport::Transport;

/// What a sign-in that ran out says: an approval not taken up in time runs
/// out too.
pub const CODE_EXPIRED: &str =
    "the sign-in ran out before this terminal received it: run telmoni login again";

/// What it adds when a poll went unanswered: the platform may have made the
/// session and lost only its answer.
const MAYBE_MADE: &str = "if you confirmed the code, a session may have been made all the same: \
    sign out any Telmoni CLI session you do not expect on your Privacy page";

/// The backoff's longest wait once polls go unanswered.
const LONGEST_WAIT: u64 = 60;

/// Starts a sign-in at `endpoint`, hands its codes to `show`, and polls,
/// `sleep` between asks, until the person answers or the code runs out.
/// Waiting is counted from the intervals slept, so a test needs no clock.
pub async fn sign_in<S, F>(
    transport: &impl Transport,
    endpoint: &str,
    sleep: S,
    show: impl FnOnce(&DeviceStart),
) -> Result<Token>
where
    S: Fn(Duration) -> F,
    F: Future<Output = ()>,
{
    let start = client::start_sign_in(transport, endpoint).await?;
    show(&start);
    let mut interval = start.interval.max(1);
    let mut remaining = start.expires_in;
    let mut unanswered = None;
    while interval < remaining {
        sleep(Duration::from_secs(interval)).await;
        remaining -= interval;
        match client::poll_sign_in(transport, endpoint, &start.device_code).await? {
            Poll::SignedIn(token) => return Ok(token),
            // An answer about this code proves no session was lost: the
            // platform forgets a code once it has handed its token over.
            Poll::Pending => unanswered = None,
            // RFC 8628 §3.5 increases the wait for every subsequent poll.
            Poll::SlowDown => {
                unanswered = None;
                interval = interval.saturating_add(5);
            }
            Poll::Denied => bail!("the sign-in was cancelled, or withdrawn, in the browser"),
            Poll::Expired => return Err(ran_out(unanswered.as_deref())),
            // Back off without undoing an interval the platform required.
            Poll::Unanswered(why) => {
                debug!(%why, "a poll went unanswered");
                interval = interval.saturating_mul(2).min(LONGEST_WAIT.max(interval));
                unanswered = Some(why);
            }
        }
    }
    Err(ran_out(unanswered.as_deref()))
}

/// The error for a sign-in that ran out, after `unanswered`, the failure of a
/// poll that went unanswered, if one did.
fn ran_out(unanswered: Option<&str>) -> anyhow::Error {
    match unanswered {
        Some(why) => anyhow!("{CODE_EXPIRED}; a poll went unanswered ({why}): {MAYBE_MADE}"),
        None => anyhow!(CODE_EXPIRED),
    }
}
