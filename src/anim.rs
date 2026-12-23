//! Small, short animations driven by the frame clock: a tick callback runs
//! only while one plays (100-200 ms), then removes itself. With GTK's
//! `gtk-enable-animations` off, the end state is set at once.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// True unless the desktop asked for no animations.
pub fn enabled() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations())
}

/// Ease-out cubic: fast start, gentle end.
pub fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// One animation slot: starting a new animation on it stops the previous
/// one, so two never fight over the same property.
#[derive(Clone, Default)]
pub struct Slot {
    generation: Rc<Cell<u32>>,
}

impl Slot {
    /// Stops the current animation where it is.
    pub fn stop(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
    }

    /// Calls `step` with the eased progress (0..=1) on every frame for
    /// `ms` milliseconds; the last call is always with 1.0.
    pub fn run(&self, widget: &impl IsA<gtk::Widget>, ms: u32, step: impl Fn(f64) + 'static) {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        if !enabled() || !widget.is_mapped() {
            step(1.0);
            return;
        }
        step(0.0);
        let current = self.generation.clone();
        let start: Cell<Option<i64>> = Cell::new(None);
        let total = f64::from(ms.max(1)) * 1000.0;
        widget.add_tick_callback(move |_, clock| {
            if current.get() != generation {
                return glib::ControlFlow::Break; // replaced: the new one finishes
            }
            let now = clock.frame_time();
            let t0 = start.get().unwrap_or_else(|| {
                start.set(Some(now));
                now
            });
            let t = (now - t0) as f64 / total;
            step(ease_out(t));
            if t >= 1.0 {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    /// Fades `widget` in from `from` opacity.
    pub fn fade_in(&self, widget: &impl IsA<gtk::Widget>, from: f64, ms: u32) {
        let w = widget.upcast_ref::<gtk::Widget>().downgrade();
        self.run(widget, ms, move |p| {
            if let Some(w) = w.upgrade() {
                w.set_opacity(from + (1.0 - from) * p);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::ease_out;

    #[test]
    fn ease_out_ends_and_clamps() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert_eq!(ease_out(2.0), 1.0);
        assert!(ease_out(0.5) > 0.5);
    }
}
