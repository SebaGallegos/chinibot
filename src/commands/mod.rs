mod music;

pub use music::{pause, play, queue, resume, skip, stop};

use crate::{Data, Error};

pub fn all() -> Vec<poise::Command<Data, Error>> {
    vec![play(), skip(), stop(), pause(), resume(), queue()]
}
