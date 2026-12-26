// SPDX-License-Identifier: GPL-3.0-only
//! Flies the camera along a route file in the running game and measures the
//! frames, or lets a person fly it and records a route. See CONTRACT.md for the outside, SOURCES.md for every number.
//!
//! - [`dll`]: runs inside the game. Puts the camera, holds clock and weather.
//! - [`starter`]: runs outside. Starts the build, checks it, loads the DLL,
//!   runs PresentMon and writes the results.
//! - [`route`], [`flight`]: the route file, and where the camera has to be.
//! - [`log`], [`judge`], [`frames`]: the DLL's log, the limits, the statistics.
//! - [`steer`], [`recorder`]: the camera that a person flies, and the recording.
//! - [`ready`]: is loading over? Asked by the DLL and again by the judge.

pub mod dll;
pub mod flight;
pub mod frames;
pub mod judge;
pub mod log;
pub mod ready;
pub mod recorder;
pub mod route;
pub mod scan;
pub mod shared;
pub mod starter;
pub mod steer;
pub mod title;
pub mod track;
