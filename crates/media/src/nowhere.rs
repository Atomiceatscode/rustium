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
    pub fn raw(_: &Track, _: bool) -> Option<Decoder> {
        None
    }
    pub fn push(&mut self, _: &Packet, _: &mut Vec<Decoded>) {}
    pub fn try_push(&mut self, _: &Packet, _: &mut Vec<Decoded>) -> bool {
        false
    }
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

pub fn encodes(_: Codec) -> bool {
    false
}
pub struct Encoded {
    pub time: f64,
    pub data: Vec<u8>,
}
pub struct Encoder;
impl Encoder {
    pub fn video(_: (u32, u32), _: u32) -> Option<Encoder> {
        None
    }
    pub fn pictures(_: (u32, u32), _: u32, _: u32, _: u32, _: bool) -> Option<Encoder> {
        None
    }
    pub fn audio(_: u32, _: u16, _: u32) -> Option<Encoder> {
        None
    }
    pub fn config(&self) -> Vec<u8> {
        Vec::new()
    }
    pub fn push(&mut self, _: &[u8], _: f64, _: f64, _: bool) -> Option<Vec<Encoded>> {
        None
    }
    pub fn drain(&mut self) -> Vec<Encoded> {
        Vec::new()
    }
}

pub fn devices(_: bool) -> Vec<(String, String)> {
    Vec::new()
}
pub struct Microphone;
impl Microphone {
    pub fn open(_: &str) -> Option<Microphone> {
        None
    }
    pub fn read(&mut self) -> Option<Vec<f32>> {
        None
    }
}
pub struct Camera;
impl Camera {
    pub fn open(_: &str, _: (u32, u32), _: f64) -> Option<Camera> {
        None
    }
    pub fn read(&mut self) -> Option<Option<rustium_paint::Bitmap>> {
        None
    }
}

pub fn ask(_: &str) -> bool {
    false
}
pub fn screen(_: (u32, u32)) -> Option<rustium_paint::Bitmap> {
    None
}
