//! The layout of a tile in the icon view: a vertical box (icon, name) that
//! knows its width is always the requested one. `gtk::Box` measures the
//! name to find it, which means text layout for every tile on every step
//! of a scroll.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Space between the icon and the name.
pub const SPACING: i32 = 4;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TileLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for TileLayout {
        const NAME: &'static str = "ZyftTileLayout";
        type Type = super::TileLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for TileLayout {}

    impl LayoutManagerImpl for TileLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            tile: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let width = tile.width_request().max(1);
            if orientation == gtk::Orientation::Horizontal {
                return (width, width, -1, -1);
            }
            let for_size = if for_size < 0 { width } else { for_size };
            let (mut min, mut natural) = (0, 0);
            let mut child = tile.first_child();
            while let Some(c) = child {
                let (m, n, _, _) = c.measure(orientation, for_size);
                child = c.next_sibling();
                let gap = if child.is_some() { SPACING } else { 0 };
                min += m + gap;
                natural += n + gap;
            }
            (min, natural, -1, -1)
        }

        fn allocate(&self, tile: &gtk::Widget, width: i32, height: i32, _: i32) {
            let mut y = 0;
            let mut child = tile.first_child();
            while let Some(c) = child {
                let (min, natural, _, _) = c.measure(gtk::Orientation::Vertical, width);
                let h = natural.min(height - y).max(min);
                c.size_allocate(&gtk::Allocation::new(0, y, width, h), -1);
                y += h + SPACING;
                child = c.next_sibling();
            }
        }
    }
}

glib::wrapper! {
    pub struct TileLayout(ObjectSubclass<imp::TileLayout>) @extends gtk::LayoutManager;
}

impl TileLayout {
    pub fn new() -> Self {
        glib::Object::new()
    }
}
