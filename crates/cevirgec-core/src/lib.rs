//! UI-independent core of cevirgec.
//!
//! Nothing in this crate knows about windows, buttons or threads; it only
//! works on plain data. That keeps it fast to test and lets every front end
//! (desktop, Android, a future web build) share exactly the same logic.

pub mod analysis;
pub mod card;
pub mod course;
pub mod crypto;
pub mod import;
pub mod pack;
pub mod practice;
pub mod review;
pub mod store;
pub mod sync;
pub mod text;
pub mod update;
