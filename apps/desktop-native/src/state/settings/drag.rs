use iced::Point;
#[derive(Clone, Debug, Default)]
pub struct Drag {
    pub cursor: Point,
    pub down: Option<(String, Point)>,
}
