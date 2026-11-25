//! The key table (DESIGN.md §9 "Key table"). One table drives the key
//! handlers, the key-hint line and the help overlay: a screen lists the
//! KeyIds that act in its current state, the app dispatches a key event to
//! the first listed id that matches it, draws the hints from the same list,
//! and builds the help from it.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// One entry of the key table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyId {
    Help,
    Move,
    Open,
    Choose,
    Back,
    Quit,
    Filter,
    Pane,
    Project,
    Edit,
    Toggle,
    Change,
    Reset,
    /// Type mode (DESIGN.md §5): enter saves the typed value.
    Save,
    /// Type mode: esc (or ctrl+c) cancels typing.
    Cancel,
    /// Type mode: F1 opens help.
    F1Help,
    /// Filter typing: enter keeps the filter.
    Keep,
    /// Filter typing: esc clears the filter.
    Clear,
    /// The enrich confirmation box: enter moves to the button.
    Next,
    /// Review: c copies the command line (OSC 52).
    Copy,
    /// Review: scroll the details.
    ScrollD,
    /// Option list: enter picks the option under the cursor.
    PickOption,
    ResetAll,
    Advanced,
    Presets,
    Run,
    Press,
    Buttons,
    ScrollV,
    Filters,
    Remove,
    Errors,
    Stop,
    Newest,
    Scroll,
    Findings,
    Resume,
    Cont,
    /// No-workspace error: enter opens the init flow.
    OpenInit,
    /// Filters panel: enter closes it, the filters stay.
    Close,
    Retry,
    Pick,
    Load,
    Rename,
    Owners,
    Force,
    /// Home: open what the next step names.
    NextStep,
    /// Home: the full list of the next step and the reminders.
    AllHints,
    /// Home and the hints list: turn git hints on (after asking) or off.
    GitHints,
    /// Guide: start a search.
    Search,
    /// Guide: n jumps to the next match, N to the previous one.
    NextMatch,
    /// Guide: the list of sections (tab).
    Contents,
    /// Review of a file-set recipe: the whole list of files it passes.
    Files,
}

/// What the table says about one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyDef {
    /// Key name in the Unicode glyph set.
    pub key: &'static str,
    /// Key name in the ASCII glyph set.
    pub ascii: &'static str,
    /// Label in the hint line.
    pub label: &'static str,
    /// Text in the help overlay.
    pub help: &'static str,
}

impl KeyId {
    /// Keys the app handles on every screen ("Everywhere" in the help).
    pub const GLOBAL: [KeyId; 3] = [KeyId::Help, KeyId::Back, KeyId::Quit];

    pub fn def(self) -> KeyDef {
        let d = |key, ascii, label, help| KeyDef {
            key,
            ascii,
            label,
            help,
        };
        match self {
            KeyId::Help => d(
                "?",
                "?",
                "help",
                "Show every key for this screen. While typing, press esc first, or F1.",
            ),
            KeyId::Move => d(
                "↑↓",
                "j/k",
                "move",
                "Move up and down. j and k work too. g and G (or Home and End) jump to the first and last row; PgUp and PgDn (or ctrl+u and ctrl+d) move a page.",
            ),
            KeyId::Open => d("enter", "enter", "open", "Open or choose the selected row."),
            KeyId::Choose => d(
                "enter",
                "enter",
                "choose",
                "Choose the selected row and go to the next step.",
            ),
            KeyId::Back => d(
                "esc",
                "esc",
                "back",
                "Go back one screen. Closes a dialog, cancels typing or clears the filter first.",
            ),
            KeyId::Quit => d(
                "q",
                "q",
                "quit",
                "Quit deepsec-tui. Asks first while a run is going or when changed settings would be lost. ctrl+c does the same outside the run view and outside typing.",
            ),
            KeyId::Filter => d(
                "/",
                "/",
                "filter",
                "Filter the list as you type. enter keeps the filter, esc clears it.",
            ),
            KeyId::Pane => d(
                "tab",
                "tab",
                "other pane",
                "Move focus to the other pane. ← and → (or h and l) do the same. Only at 120 columns or wider.",
            ),
            KeyId::Project => d(
                "p",
                "p",
                "project",
                "Pick another project in this workspace.",
            ),
            KeyId::Edit => d(
                "enter",
                "enter",
                "edit",
                "Start typing in a text setting, or open the list of options of a choice setting. On a section row, opens or closes the section. enter saves the typed value, esc cancels it.",
            ),
            KeyId::Toggle => d(
                "space",
                "space",
                "toggle",
                "Turn the selected setting on or off, step a choice, or pick the selected option.",
            ),
            KeyId::Change => d(
                "←→",
                "h/l",
                "change",
                "Step a choice setting to the previous or next value.",
            ),
            KeyId::Reset => d(
                "d",
                "d",
                "default",
                "Set the selected setting back to the deepsec default.",
            ),
            KeyId::Save => d("enter", "enter", "save", "Save the typed value."),
            KeyId::Cancel => d(
                "esc",
                "esc",
                "cancel",
                "Cancel typing; the value stays as it was. ctrl+c does the same.",
            ),
            KeyId::F1Help => d(
                "F1",
                "F1",
                "help",
                "Show every key for this screen while typing.",
            ),
            KeyId::Keep => d(
                "enter",
                "enter",
                "keep",
                "Keep the filter and go back to the list.",
            ),
            KeyId::Clear => d("esc", "esc", "clear", "Clear the filter."),
            KeyId::Next => d(
                "enter",
                "enter",
                "next",
                "Move to the next control. It never presses a button.",
            ),
            KeyId::Copy => d(
                "c",
                "c",
                "copy",
                "Copy the command line to the clipboard (OSC 52; some terminals ignore it).",
            ),
            KeyId::ScrollD => d("↑↓", "j/k", "scroll", "Scroll the details of the review."),
            KeyId::PickOption => d(
                "enter",
                "enter",
                "pick",
                "Pick the option under the cursor and close the list.",
            ),
            KeyId::ResetAll => d(
                "x",
                "x",
                "remove changes",
                "Remove every change: set all settings back to the deepsec default.",
            ),
            KeyId::Advanced => d("a", "a", "advanced", "Show or hide the advanced settings."),
            KeyId::Presets => d(
                "s",
                "s",
                "presets",
                "Open presets: load saved settings, or save these settings as a preset.",
            ),
            KeyId::Run => d(
                "r",
                "r",
                "review and run",
                "Go to the review screen, where the run starts. Nothing runs before you confirm there. On a past run, prepares a new run of it.",
            ),
            KeyId::Press => d("enter", "enter", "press", "Press the focused button."),
            KeyId::Buttons => d(
                "←→",
                "h/l",
                "buttons",
                "Move between the buttons. tab works too.",
            ),
            KeyId::ScrollV => d("↑↓", "j/k", "scroll", "Scroll the text."),
            KeyId::Filters => d(
                "f",
                "f",
                "filters",
                "Choose severity and check-result filters.",
            ),
            KeyId::Remove => d(
                "x",
                "x",
                "remove",
                "Remove: clears every filter, or deletes the selected preset after asking.",
            ),
            KeyId::Errors => d(
                "e",
                "e",
                "files in error",
                "Show files whose investigation ended in an error.",
            ),
            KeyId::Stop => d(
                "esc",
                "esc",
                "stop run…",
                "Stop the run, after asking. ctrl+c does the same. Finished batches are kept and the run can be resumed.",
            ),
            KeyId::Newest => d(
                "G",
                "G",
                "newest",
                "Jump to the newest log line and follow new lines again.",
            ),
            KeyId::Scroll => d(
                "↑↓",
                "j/k",
                "scroll log",
                "Scroll the log. Scrolling up pauses following.",
            ),
            KeyId::Findings => d(
                "enter",
                "enter",
                "open findings",
                "Open the findings of this run.",
            ),
            KeyId::Resume => d(
                "r",
                "r",
                "resume",
                "Prepare a resume of this run on the review screen.",
            ),
            KeyId::Cont => d(
                "enter",
                "enter",
                "go to Home",
                "Go on to Home. Commands that need no model (scan, report, export, status, metrics, findings) work there.",
            ),
            KeyId::Close => d(
                "enter",
                "enter",
                "close",
                "Close the filters panel. The filters you set stay; esc does the same.",
            ),
            KeyId::OpenInit => d(
                "enter",
                "enter",
                "open init",
                "Open init, which sets up a workspace here, starting with its model step. Nothing runs before you confirm on its review screen.",
            ),
            KeyId::Retry => d(
                "r",
                "r",
                "check again",
                "Check again after you fixed the cause.",
            ),
            KeyId::Pick => d(
                "enter",
                "enter",
                "pick",
                "Make the selected project the current one.",
            ),
            KeyId::Load => d(
                "enter",
                "enter",
                "load",
                "Load the selected preset into the settings, or save a new one.",
            ),
            KeyId::Rename => d("n", "n", "rename", "Give the selected preset a new name."),
            KeyId::Owners => d(
                "o",
                "o",
                "owners",
                "Show or hide the names of the people who own the file of this finding. They are personal data; e-mail addresses are never shown.",
            ),
            KeyId::Force => d(
                "ctrl+c",
                "ctrl+c",
                "force stop",
                "While stopping: stop now. The batches in progress are lost.",
            ),
            KeyId::NextStep => d(
                "w",
                "w",
                "next step",
                "Open what the next step names: a ready-made check with its settings filled in, or the screen to look at. Nothing runs before you confirm on the review screen.",
            ),
            KeyId::AllHints => d(
                "m",
                "m",
                "all hints",
                "Show the next step and every reminder in a list; enter on a line opens what it names.",
            ),
            KeyId::GitHints => d(
                "t",
                "t",
                "git hints",
                "Turn git hints on or off for this project. Turning them on asks first: the tool then runs read-only git commands in the code folder.",
            ),
            KeyId::Search => d(
                "/",
                "/",
                "search",
                "Search the text as you type. enter keeps the search, esc clears it. Lower case finds both cases; a capital letter makes the case count.",
            ),
            KeyId::NextMatch => d(
                "n N",
                "n N",
                "next match",
                "Jump to the next match of the search; N jumps to the previous one.",
            ),
            KeyId::Contents => d(
                "tab",
                "tab",
                "contents",
                "Show the list of sections, or go back to the text. In the list, enter jumps to the section under the cursor.",
            ),
            KeyId::Files => d(
                "v",
                "v",
                "files",
                "Show every file this check passes to deepsec, and the names it leaves out because deepsec cannot read them from a list.",
            ),
        }
    }

    /// The key name for the glyph set in use.
    pub fn key_name(self, ascii: bool) -> &'static str {
        let d = self.def();
        if ascii { d.ascii } else { d.key }
    }

    /// Whether this key event is this table entry (browse mode).
    pub fn matches(self, ev: &KeyEvent) -> bool {
        if ev.kind == KeyEventKind::Release {
            return false;
        }
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
        let ch = |c: char| !ctrl && ev.code == KeyCode::Char(c);
        let enter = ev.code == KeyCode::Enter;
        let lr = matches!(ev.code, KeyCode::Left | KeyCode::Right) || ch('h') || ch('l');
        let ud = matches!(
            ev.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
        ) || ch('j')
            || ch('k')
            || ch('g')
            || ch('G')
            || (ctrl && matches!(ev.code, KeyCode::Char('u') | KeyCode::Char('d')));
        match self {
            KeyId::Help => ch('?') || ev.code == KeyCode::F(1),
            KeyId::Move | KeyId::ScrollV | KeyId::Scroll | KeyId::ScrollD => ud,
            KeyId::Open
            | KeyId::Choose
            | KeyId::Edit
            | KeyId::Press
            | KeyId::Findings
            | KeyId::Cont
            | KeyId::OpenInit
            | KeyId::Close
            | KeyId::Load
            | KeyId::Save
            | KeyId::Keep
            | KeyId::Next
            | KeyId::PickOption => enter,
            KeyId::Back | KeyId::Cancel | KeyId::Clear => ev.code == KeyCode::Esc,
            KeyId::F1Help => ev.code == KeyCode::F(1),
            KeyId::Copy => ch('c'),
            KeyId::Quit => ch('q') || is_ctrl_c(ev),
            KeyId::Filter => ch('/'),
            KeyId::Pane => lr || matches!(ev.code, KeyCode::Tab | KeyCode::BackTab),
            KeyId::Project => ch('p'),
            KeyId::Toggle => ch(' '),
            KeyId::Change => lr,
            KeyId::Reset => ch('d'),
            KeyId::ResetAll | KeyId::Remove => ch('x'),
            KeyId::Advanced => ch('a'),
            KeyId::Presets => ch('s'),
            KeyId::Run | KeyId::Resume | KeyId::Retry => ch('r'),
            KeyId::Buttons => lr || matches!(ev.code, KeyCode::Tab | KeyCode::BackTab),
            KeyId::Filters => ch('f'),
            KeyId::Errors => ch('e'),
            KeyId::Stop => ev.code == KeyCode::Esc || is_ctrl_c(ev),
            KeyId::Force => is_ctrl_c(ev),
            KeyId::Newest => ch('G') || ev.code == KeyCode::End,
            KeyId::Pick => enter,
            KeyId::Rename => ch('n'),
            KeyId::Owners => ch('o'),
            KeyId::NextStep => ch('w'),
            KeyId::AllHints => ch('m'),
            KeyId::GitHints => ch('t'),
            KeyId::Search => ch('/'),
            KeyId::NextMatch => ch('n') || ch('N'),
            KeyId::Contents => matches!(ev.code, KeyCode::Tab | KeyCode::BackTab),
            KeyId::Files => ch('v'),
        }
    }
}

pub fn is_ctrl_c(ev: &KeyEvent) -> bool {
    ev.modifiers.contains(KeyModifiers::CONTROL) && ev.code == KeyCode::Char('c')
}

/// Which way a list key moves the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
}

/// The movement of a Move / ScrollV / Scroll key.
pub fn nav(ev: &KeyEvent) -> Option<Nav> {
    let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
    Some(match ev.code {
        KeyCode::Up => Nav::Up,
        KeyCode::Down => Nav::Down,
        KeyCode::PageUp => Nav::PageUp,
        KeyCode::PageDown => Nav::PageDown,
        KeyCode::Home => Nav::First,
        KeyCode::End => Nav::Last,
        KeyCode::Char('u') if ctrl => Nav::PageUp,
        KeyCode::Char('d') if ctrl => Nav::PageDown,
        KeyCode::Char('k') => Nav::Up,
        KeyCode::Char('j') => Nav::Down,
        KeyCode::Char('g') => Nav::First,
        KeyCode::Char('G') => Nav::Last,
        _ => return None,
    })
}

/// Apply a movement to a cursor over len rows; page is the visible height.
pub fn apply_nav(cursor: usize, len: usize, page: usize, n: Nav) -> usize {
    if len == 0 {
        return 0;
    }
    let last = len - 1;
    let page = page.max(1);
    match n {
        Nav::Up => cursor.saturating_sub(1),
        Nav::Down => (cursor + 1).min(last),
        Nav::PageUp => cursor.saturating_sub(page),
        Nav::PageDown => (cursor + page).min(last),
        Nav::First => 0,
        Nav::Last => last,
    }
}

/// Left (-1) or right (+1) for Change / Buttons / Pane keys.
pub fn horizontal(ev: &KeyEvent) -> i32 {
    match ev.code {
        KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => -1,
        KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [KeyId; 53] = [
        KeyId::Search,
        KeyId::NextMatch,
        KeyId::Contents,
        KeyId::NextStep,
        KeyId::AllHints,
        KeyId::GitHints,
        KeyId::Save,
        KeyId::Cancel,
        KeyId::F1Help,
        KeyId::Keep,
        KeyId::Clear,
        KeyId::Next,
        KeyId::Copy,
        KeyId::ScrollD,
        KeyId::PickOption,
        KeyId::Help,
        KeyId::Move,
        KeyId::Open,
        KeyId::Choose,
        KeyId::Back,
        KeyId::Quit,
        KeyId::Filter,
        KeyId::Pane,
        KeyId::Project,
        KeyId::Edit,
        KeyId::Toggle,
        KeyId::Change,
        KeyId::Reset,
        KeyId::ResetAll,
        KeyId::Advanced,
        KeyId::Presets,
        KeyId::Run,
        KeyId::Press,
        KeyId::Buttons,
        KeyId::ScrollV,
        KeyId::Filters,
        KeyId::Remove,
        KeyId::Errors,
        KeyId::Stop,
        KeyId::Newest,
        KeyId::Scroll,
        KeyId::Findings,
        KeyId::Resume,
        KeyId::Cont,
        KeyId::OpenInit,
        KeyId::Close,
        KeyId::Retry,
        KeyId::Pick,
        KeyId::Load,
        KeyId::Rename,
        KeyId::Owners,
        KeyId::Force,
        KeyId::Files,
    ];

    // The help overlay and the hint line are built from this table: every entry needs all four texts.
    #[test]
    fn every_key_has_name_label_and_help() {
        for k in ALL {
            let d = k.def();
            assert!(
                !d.key.is_empty()
                    && !d.ascii.is_empty()
                    && !d.label.is_empty()
                    && !d.help.is_empty(),
                "{k:?}"
            );
            assert!(d.ascii.is_ascii(), "{k:?}");
        }
    }

    // DESIGN.md §5: arrows and vim keys both work for lists.
    #[test]
    fn vim_and_arrow_keys_move() {
        let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
        assert_eq!(nav(&k(KeyCode::Char('j'))), Some(Nav::Down));
        assert_eq!(nav(&k(KeyCode::Down)), Some(Nav::Down));
        assert_eq!(
            nav(&KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Some(Nav::PageDown)
        );
        assert!(KeyId::Move.matches(&k(KeyCode::Char('G'))));
        assert!(!KeyId::Reset.matches(&KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)));
        assert_eq!(apply_nav(0, 5, 3, Nav::PageDown), 3);
        assert_eq!(apply_nav(4, 5, 3, Nav::Down), 4);
    }
}
