//! A white rectangle represents a person in the simulated camera's RGB image.
use crate::messages::{Detection, Image, ObjectClass};
use std::{ops::Range, time::Duration};

pub const FRAME_PERIOD: Duration = Duration::from_nanos(33_333_334);

const SIDE: usize = 8;
const X: Range<usize> = 3..5;
const Y: Range<usize> = 1..7;

pub fn scene(person: bool) -> Image {
    let mut rgb = vec![0; SIDE * SIDE * 3];
    if person {
        for y in Y {
            let row = y * SIDE;
            rgb[(row + X.start) * 3..(row + X.end) * 3].fill(255);
        }
    }
    Image {
        width: SIDE as u32,
        height: SIDE as u32,
        rgb,
    }
}

pub fn detect(image: &Image) -> Vec<Detection> {
    if !image.rgb.contains(&255) {
        return Vec::new();
    }
    vec![Detection {
        class: ObjectClass::Person,
        confidence: 1.0,
        min: [X.start as f32, Y.start as f32],
        size: [X.len() as f32, Y.len() as f32],
    }]
}
