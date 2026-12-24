//! macOS CoreAudio backend via `cpal`.

use std::process::Child;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use super::{CpalCapture, CpalPlayback};

pub(crate) struct EchoCancel;

impl EchoCancel {
    pub(crate) fn start(_mic: &str, _speaker: &str, _noise_suppression: bool) -> Option<Self> {
        None
    }
}

pub(crate) struct PlatformCapture(CpalCapture);

impl PlatformCapture {
    pub(crate) fn open(dev: &str, _child_slot: &Arc<Mutex<Option<Child>>>) -> Option<Self> {
        CpalCapture::open(dev).map(Self)
    }

    pub(crate) fn recv_pcm_frame(
        &mut self,
        stop: &AtomicBool,
        reload: &AtomicBool,
    ) -> Option<Vec<i16>> {
        self.0.recv_frame(stop, reload)
    }
}

pub(crate) struct PlatformPlayback(CpalPlayback);

impl PlatformPlayback {
    pub(crate) fn open(
        dev: &str,
        _group_mode: bool,
        _child_slot: &Arc<Mutex<Option<Child>>>,
    ) -> Option<Self> {
        CpalPlayback::open(dev).map(Self)
    }

    pub(crate) fn write_pcm_16k(&mut self, pcm: &[i16]) -> bool {
        self.0.write_pcm_16k(pcm)
    }

    pub(crate) fn write_silence_frame(&mut self) -> bool {
        self.0.is_alive()
    }

    pub(crate) fn finish_and_drain(self, max_wait: std::time::Duration) {
        self.0.wait_drain(max_wait);
    }
}
