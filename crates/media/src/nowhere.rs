//! Stands in where decoding and sound are not there yet: nothing can be played.

use crate::player::Decoded;
use crate::{Codec, Packet, Track};
use std::collections::VecDeque;

pub fn enter() {}
pub fn decodes(_: Codec) -> bool {
    false
}

pub struct Decoder;
impl Decoder {
    pub fn new(_: &Track) -> Option<Decoder> {
        None
    }
    pub fn push(&mut self, _: &Packet, _: &mut Vec<Decoded>) {}
    pub fn drain(&mut self) -> Vec<Decoded> {
        Vec::new()
    }
    pub fn flush(&mut self) {}
}

pub struct Speaker {
    pub queue: f64,
}
impl Speaker {
    pub fn open(_: u32, _: u16) -> Option<Speaker> {
        None
    }
    pub fn stop(&mut self, _: bool) {}
    pub fn queued(&self) -> f64 {
        0.0
    }
    pub fn play(&mut self, _: &mut VecDeque<f32>, _: f32, _: f64, _: f64) -> usize {
        0
    }
}
