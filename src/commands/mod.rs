mod music;

pub use music::{pause, play, playlist, queue, resume, skip, stop};

use crate::{Data, Error};

pub fn all() -> Vec<poise::Command<Data, Error>> {
    vec![
        play(),
        playlist(),
        skip(),
        stop(),
        pause(),
        resume(),
        queue(),
    ]
}
