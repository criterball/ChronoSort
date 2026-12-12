//! Ask the AI: the local vision model (llama-server on 127.0.0.1, offline) that suggests a year for uncertain
//! photos in the sort flow's Check step. One engine for the app; it is stopped when ChronoSort closes so it
//! never keeps running (and holding graphics memory) in the background.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct Ask {
    pub vision: Arc<cs_app::vision::Vision>,
    /// A batch of photos is being looked at.
    pub running: Arc<AtomicBool>,
}

impl Ask {
    pub fn busy(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Never leave the AI engine running after ChronoSort closes. Does not wait: a busy engine is ended by its
    /// job object when ChronoSort's process ends.
    pub fn stop_engine(&mut self) {
        self.vision.stop_now();
    }

    /// "Turn the AI off" (frees the graphics memory), on a thread so the window stays responsive.
    pub fn turn_off(&self) {
        self.vision.cancel.store(true, Ordering::Relaxed);
        let v = self.vision.clone();
        std::thread::spawn(move || v.stop());
    }
}
