use crate::tokens;
use iced::animation::Interpolable;
use iced::{Color, Rectangle};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub bounds: Rectangle,
    pub opacity: f32,
    pub ink: Color,
    pub radius: f32,
    pub angle: f32,
}

impl Pose {
    pub fn new(bounds: Rectangle, ink: Color) -> Self {
        Self {
            bounds,
            ink,
            opacity: 1.,
            radius: 0.,
            angle: 0.,
        }
    }
}

impl Interpolable for Pose {
    fn interpolated(&self, end: Self, t: f32) -> Self {
        if t <= 0. {
            return *self;
        }
        if t >= 1. {
            return end;
        }
        let lerp = |a: f32, b: f32| a.interpolated(b, t);
        let (a, b) = (self.bounds, end.bounds);
        Self {
            bounds: Rectangle {
                x: lerp(a.x, b.x),
                y: lerp(a.y, b.y),
                width: lerp(a.width, b.width),
                height: lerp(a.height, b.height),
            },
            opacity: lerp(self.opacity, end.opacity),
            ink: tokens::mix(end.ink, self.ink, t),
            radius: lerp(self.radius, end.radius),
            angle: lerp(self.angle, end.angle),
        }
    }
}
