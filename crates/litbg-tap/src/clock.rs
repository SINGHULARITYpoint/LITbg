//! The words next to the taskbar clock. Windows' own text is never touched, so the clock can't
//! freeze or go wrong: our text is an element of its own beside it, and the clock moves over by a
//! margin. Everything here runs on Explorer's XAML thread.
//!
//! What we expect, on Windows 11: a `Grid` called `ContainerGrid`, in it a panel, and in that the
//! text blocks `TimeInnerTextBlock` and `DateInnerTextBlock`. If it looks any different, nothing
//! is changed.

use std::cell::RefCell;

use windows_core::{HSTRING, Interface};

use crate::log;
use crate::xaml::{
    DependencyObject, FrameworkElement, HorizontalAlignment, Panel, Size, TextAlignment, TextBlock, Thickness, UIElement,
    VerticalAlignment, VisualTreeHelper,
};

/// Space between our text and the clock.
const GAP: f64 = 12.0;
/// Our text may get this much narrower before the clock moves back, so that the tray icons don't
/// shuffle about whenever a number loses a digit.
const SLACK: f64 = 40.0;

struct Clock {
    /// XAML diagnostics' number for the time text.
    handle: u64,
    time: TextBlock,
    ours: Option<Ours>,
    /// Said once in the log.
    refused: bool,
}

struct Ours {
    text: TextBlock,
    grid: Panel,
    /// The clock's own panel, and the margin it came with.
    clock: FrameworkElement,
    margin: Thickness,
    width: f64,
}

thread_local! {
    static CLOCKS: RefCell<Vec<Clock>> = const { RefCell::new(Vec::new()) };
    /// Our texts whose clock went away, to be taken out once the tree is not changing.
    static LEFT: RefCell<Vec<Ours>> = const { RefCell::new(Vec::new()) };
}

pub fn found(handle: u64, time: TextBlock) {
    log(&format!("taskbar clock found (handle {handle})"));
    CLOCKS.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.push(Clock { handle, time, ours: None, refused: false });
        }
    });
}

/// Returns whether something of ours is left behind, for the next `show` to take away.
pub fn gone(handle: u64) -> bool {
    let left = CLOCKS.with(|c| {
        let mut c = c.try_borrow_mut().ok()?;
        let at = c.iter().position(|c| c.handle == handle)?;
        c.remove(at).ours
    });
    let Some(left) = left else { return false };
    LEFT.with(|l| l.try_borrow_mut().map(|mut l| l.push(left)).is_ok())
}

/// Shows `text` beside every clock, or takes it away if it is empty. False if there was something
/// to show and no clock to show it at.
pub fn show(text: &str) -> bool {
    LEFT.with(|l| l.try_borrow_mut().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()).into_iter().for_each(Ours::remove);
    CLOCKS.with(|c| {
        let Ok(mut clocks) = c.try_borrow_mut() else { return false };
        let mut shown = false;
        for c in clocks.iter_mut() {
            if text.is_empty() {
                c.take_away();
                continue;
            }
            match c.put(text) {
                Ok(()) => shown = true,
                Err(e) => {
                    if !c.refused {
                        c.refused = true;
                        log(&format!("the taskbar clock looks different than expected, leaving it alone: {e}"));
                    }
                    c.take_away();
                }
            }
        }
        shown || text.is_empty()
    })
}

fn parent(e: &impl Interface) -> windows_core::Result<DependencyObject> {
    VisualTreeHelper::GetParent(&e.cast::<DependencyObject>()?)
}

/// How far to push the clock: at once when more room is needed, late when less is.
fn room(now: f64, needed: f64) -> f64 {
    if needed > now || needed < now - SLACK { needed } else { now }
}

impl Clock {
    fn put(&mut self, text: &str) -> windows_core::Result<()> {
        if self.ours.is_none() {
            self.ours = Some(Ours::add(&self.time)?);
        }
        let Some(o) = &mut self.ours else { return Ok(()) };
        o.text.SetText(&HSTRING::from(text))?;
        // The clock's colour changes with the light and dark theme, and its size with the settings.
        o.text.SetForeground(&self.time.Foreground()?)?;
        o.text.SetFontSize(self.time.FontSize()?)?;
        let ui: UIElement = o.text.cast()?;
        ui.Measure(Size { Width: f32::INFINITY, Height: f32::INFINITY })?;
        let width = room(o.width, ui.DesiredSize()?.Width as f64);
        if width != o.width {
            o.clock.SetMargin(Thickness { Left: o.margin.Left + width + GAP, ..o.margin })?;
            o.width = width;
        }
        Ok(())
    }

    fn take_away(&mut self) {
        if let Some(o) = self.ours.take() {
            o.remove();
        }
    }
}

impl Ours {
    fn add(time: &TextBlock) -> windows_core::Result<Ours> {
        let clock: FrameworkElement = parent(time)?.cast::<Panel>()?.cast()?;
        let grid = parent(&clock)?;
        if grid.cast::<FrameworkElement>()?.Name()? != "ContainerGrid" {
            return Err(windows_core::Error::new(windows::Win32::Foundation::E_FAIL, "no ContainerGrid around it"));
        }
        let grid: Panel = grid.cast()?;
        let margin = clock.Margin()?;
        let text = TextBlock::new()?;
        text.SetTextAlignment(TextAlignment::Right)?;
        let fe: FrameworkElement = text.cast()?;
        fe.SetHorizontalAlignment(HorizontalAlignment::Left)?;
        fe.SetVerticalAlignment(VerticalAlignment::Center)?;
        // Clicks go to the clock, as if we weren't there.
        text.cast::<UIElement>()?.SetIsHitTestVisible(false)?;
        grid.Children()?.Append(&text.cast::<UIElement>()?)?;
        Ok(Ours { text, grid, clock, margin, width: 0.0 })
    }

    fn remove(self) {
        let _ = self.clock.SetMargin(self.margin);
        let _ = (|| {
            let (all, me) = (self.grid.Children()?, self.text.cast::<UIElement>()?);
            let mut at = 0;
            if all.IndexOf(&me, &mut at)? {
                all.RemoveAt(at)?;
            }
            windows_core::Result::Ok(())
        })();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_makes_room_at_once_and_moves_back_late() {
        assert_eq!(room(0.0, 120.0), 120.0);
        assert_eq!(room(120.0, 127.0), 127.0);
        assert_eq!(room(127.0, 120.0), 127.0);
        assert_eq!(room(127.0, 80.0), 80.0);
    }
}
