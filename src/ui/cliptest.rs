//! The golden clip check (DESIGN.md §4 Clip rule), for tests of every
//! screen: render with TestBackend, then call [check]. It fails on text
//! that [crate::ui::widgets::draw_lines] had to cut (no ellipsis), on a
//! box side that text was drawn over, and on a line wider than the screen
//! (impossible in a buffer, so not checked).

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

use crate::ui::widgets::{clip_record_start, clip_record_take};

const CORNERS_TL: [&str; 2] = ["┌", "┏"];
const SIDES: [&str; 2] = ["│", "┃"];
const CORNERS_BL: [&str; 2] = ["└", "┗"];

/// Faults in a drawn buffer: every box whose top-left corner is found must
/// have unbroken left and right sides down to its bottom corners.
pub fn border_faults(buf: &Buffer) -> Vec<String> {
    let a = buf.area;
    let sym = |x: u16, y: u16| buf[(x, y)].symbol().to_string();
    // Every box: (left, top, right, bottom).
    let mut boxes = Vec::new();
    for y in a.top()..a.bottom() {
        for x in a.left()..a.right() {
            if !CORNERS_TL.contains(&sym(x, y).as_str()) {
                continue;
            }
            let by = (y + 1..a.bottom()).find(|&yy| CORNERS_BL.contains(&sym(x, yy).as_str()));
            let rx = (x + 1..a.right()).find(|&xx| matches!(sym(xx, y).as_str(), "┐" | "┓"));
            if let (Some(by), Some(rx)) = (by, rx) {
                boxes.push((x, y, rx, by));
            }
        }
    }
    // A cell under another box drawn over this one (a dialog, an option
    // list) is not a fault of this box.
    let covered = |me: usize, x: u16, y: u16| {
        boxes
            .iter()
            .enumerate()
            .any(|(i, b)| i != me && x >= b.0 && x <= b.2 && y >= b.1 && y <= b.3)
    };
    let mut out = Vec::new();
    for (me, &(x, y, rx, by)) in boxes.iter().enumerate() {
        {
            for yy in y + 1..by {
                for xx in [x, rx] {
                    let s = sym(xx, yy);
                    if !SIDES.contains(&s.as_str()) && !covered(me, xx, yy) {
                        out.push(format!("text on a border at {xx},{yy}: {s:?}"));
                    }
                }
            }
        }
    }
    out
}

/// Draw with draw and check the clip rule; returns every fault with the
/// rendered screen for the message.
pub fn check(w: u16, h: u16, draw: impl FnOnce(&mut ratatui::Frame)) -> Result<(), String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).expect("test terminal");
    clip_record_start();
    t.draw(draw).expect("draw");
    let mut faults = clip_record_take();
    let buf = t.backend().buffer().clone();
    faults.extend(border_faults(&buf));
    if faults.is_empty() {
        return Ok(());
    }
    let screen: Vec<String> = (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect();
    Err(format!("{}\n{}", faults.join("\n"), screen.join("\n")))
}
