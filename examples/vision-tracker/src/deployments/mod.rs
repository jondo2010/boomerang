//! Select implementations before the scheduler compiles each execution image.
pub mod live;
pub mod replay;
#[cfg(test)]
pub mod scripted;
pub mod synthetic;
