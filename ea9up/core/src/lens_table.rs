//! The 27 focal-coded lens presets (generated into the firmware image by
//! gen_optical.py).  Task 4 extends this module with table locate/patch;
//! the focal list is defined here because cfg's CALR validation needs it.

/// Focal lengths in mm, one preset each, in dial order.
pub const FOCALS: [u16; 27] = [
    14, 15, 18, 21, 24, 25, 28, 32, 35, 40, 45, 50, 56, 60, 75, 80, 90, 100,
    110, 135, 140, 160, 180, 200, 220, 250, 280,
];
