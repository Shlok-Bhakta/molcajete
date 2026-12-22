//! The pages of the sections that have rows of their own: the rows, made
//! from what was last read, and what the presses particular to that section
//! do. Activity's one row, the graphs, is made in rows.rs; moving around,
//! pop-ups and the changes they start are shared, in moving.rs.

mod about;
mod bluetooth;
mod controllers;
mod network;
mod picture;
mod power;
mod sound;
mod storage;
mod tv;
mod videos;

pub(super) use videos::video_rows;
