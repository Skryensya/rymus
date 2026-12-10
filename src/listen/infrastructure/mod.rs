// The domain's ports made real.
#[cfg_attr(test, allow(dead_code))] // the tests never open the microphone
pub mod ffmpeg;
mod fingerprint;
#[cfg_attr(test, allow(dead_code))] // nor ask the real server
pub mod shazam;
pub mod youtube;
