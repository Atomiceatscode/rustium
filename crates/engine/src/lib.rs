//! The page engine: documents with their resources, layout, scripts and
//! interaction, without any window.

mod ahead;
mod anchor;
mod audio;
mod caret;
mod carousel;
mod core;
mod encoding;
pub mod fetcher;
mod forms;
mod glide;
mod highlight;
mod images;
mod interact;
mod js;
mod motion;
mod maps;
mod moving;
mod mutate;
mod picker;
mod pictures;
mod popup;
mod page;
mod caches;
mod idb;
mod pointed;
mod snap;
mod smil;
mod smil_values;
mod post;
mod script;
mod skipping;
mod slots;
mod service;
mod sheets;
mod timelines;
mod validity;
mod policy;
mod webfonts;
mod worker;

pub use crate::core::{Action, Core, Env, Shared};
pub use interact::{Key, Modifiers};
pub use rustium_media::silence;
pub use js::capture::pretend;
pub use js::{ask_with, tidy_with, Dialog};
pub use page::{attachment, error_page, message_page, Page};
