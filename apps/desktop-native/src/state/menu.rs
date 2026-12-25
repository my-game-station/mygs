//! The menu of actions over the window, as data: a cover, a copy in Variants, an account, a device.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The focus key; what it does is its owner's.
    pub key: String,
    pub label: String,
    pub icon: Option<&'static str>,
    /// It asks to take something away.
    pub danger: bool,
    /// It goes on to a page, a window or a question, and has an arrow. Without, it acts at once.
    pub opens: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Menu {
    pub title: String,
    /// A line under the title, and what is wrong.
    pub note: String,
    pub problem: String,
    pub items: Vec<Item>,
}
