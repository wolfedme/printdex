//! AI print advice (spec 2026-12-20): local facts about a model's shape,
//! rule-based findings, the request sent to the user's chosen AI and the
//! answer it gives back. Nothing here changes a model file.

pub mod facts;

pub use facts::{Axis, OrientationFacts, PartFacts, Turn, facts_of};
