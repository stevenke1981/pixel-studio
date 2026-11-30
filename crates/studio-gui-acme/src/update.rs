//! Pure state transition: applies one `Msg` to the `Model` and returns the effects.

use crate::contracts::{Effect, Msg};
use crate::host::Host;
use crate::model::Model;

pub fn update(m: &mut Model, msg: Msg, host: &mut dyn Host) -> Vec<Effect> {
    let _ = (m, msg, host);
    todo!("message handling is not implemented yet")
}
