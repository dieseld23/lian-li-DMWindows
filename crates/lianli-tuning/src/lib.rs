//! Measurement, fitting and optimization for cooling modes. No hardware access.

pub mod burst;
pub mod conductor;
pub mod cooldown;
pub mod curves;
pub mod disturbed;
pub mod export;
pub mod findings;
pub mod glide;
pub mod hearing;
pub mod import;
pub mod limits;
pub mod loudness;
pub mod mode_check;
pub mod optimize;
pub mod parts;
pub mod plan;
pub mod profile;
pub mod quick;
pub mod replay;
pub mod runlog;
pub mod settle;
#[cfg(test)]
mod sim;
pub mod sound;
pub mod sound_map;
pub mod spectrum;
pub mod sweep;
pub mod thermal;
mod vigil;
pub mod watch;
