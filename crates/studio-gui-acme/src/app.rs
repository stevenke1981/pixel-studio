//! Application shell: owns the model and the host and routes messages through `update`.

use crate::host::Host;
use crate::model::Model;
use crate::strings::detect_zh;

pub struct App {
    pub model: Model,
    pub host: Box<dyn Host>,
}

impl App {
    pub fn new(host: Box<dyn Host>) -> Self {
        Self {
            model: Model::new(detect_zh()),
            host,
        }
    }
}
