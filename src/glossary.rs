//! The words a first-time user meets without an explanation (DESIGN.md §6
//! Glossary): one sentence each, the one source for the `?` help of every
//! screen that can show the word, for the context line of a selected row
//! that shows it, and for the guide (docs/GUIDE.md, section 1, "The words
//! mean this"; a test fails when the guide's sentence differs).

/// One word or phrase and its plain sentence.
#[derive(Debug, PartialEq, Eq)]
pub struct Term {
    /// The words as the screens show them.
    pub words: &'static str,
    /// What they mean, one plain sentence.
    pub sentence: &'static str,
    /// Lower-case phrases that show the word in a text.
    finds: &'static [&'static str],
}

impl Term {
    /// `<words>: <sentence>`, the help line and the context-line part.
    pub fn line(&self) -> String {
        format!("{}: {}", self.words, self.sentence)
    }

    /// Whether `text` shows this word.
    pub fn in_text(&self, text: &str) -> bool {
        let lower = text.to_lowercase();
        if std::ptr::eq(self, &PASS) {
            // "pass 3", "new pass", not the verb ("does not pass them").
            return lower
                .match_indices("pass ")
                .any(|(i, _)| lower[i + 5..].starts_with(|c: char| c.is_ascii_digit()))
                || self.finds.iter().any(|f| lower.contains(f));
        }
        self.finds.iter().any(|f| lower.contains(f))
    }
}

pub const REVIEWED: Term = Term {
    words: "reviewed in their current version",
    sentence: "deepsec's AI reviewed the file after its last scan, and the file has not changed since.",
    finds: &[
        "reviewed in their current version",
        "reviewed in its current version",
    ],
};

pub const MAY_HAVE_CHANGED: Term = Term {
    words: "may have changed since their last review",
    sentence: "deepsec scanned the file again after its last AI review and does not record which version the AI read, so it may need a review again.",
    finds: &["may have changed since"],
};

pub const LEFT_OUT: Term = Term {
    words: "left out",
    sentence: "deepsec-tui does not pass these files to deepsec, for example links and very large or unreadable files (the full list, m, gives the reason for each), and it leaves deepsec's own workspace files out of every count.",
    finds: &["left out"],
};

pub const SKIPPED: Term = Term {
    words: "skipped by deepsec's ignore rules",
    sentence: "deepsec skips these files by default (tests, build output such as dist, .md files and similar), so a check does not pass them.",
    finds: &["skipped by deepsec's ignore rules"],
};

pub const ENDED_EARLY: Term = Term {
    words: "ended early",
    sentence: "deepsec marked the run as ended with an error, which it does both when a run is stopped and when it fails; the batches that finished are kept.",
    finds: &["ended early"],
};

pub const KILLED: Term = Term {
    words: "killed",
    sentence: "the run's record still says running but its process is gone (ended by SIGKILL, a signal deepsec does not handle, or a crash); the batches that finished are kept.",
    finds: &["killed"],
};

pub const NOT_KNOWN: Term = Term {
    words: "not known",
    sentence: "the run is recorded as running on another machine and took its files over an hour ago; deepsec-tui cannot see that machine, so whether it still runs is not known.",
    finds: &["not known"],
};

pub const UNREPORTED: Term = Term {
    words: "unreported, no cost reported",
    sentence: "deepsec recorded a cost of 0, which it does when the model reports no price, so the run may still have cost money.",
    finds: &["unreported", "no cost reported"],
};

pub const PASS: Term = Term {
    words: "pass",
    sentence: "a pass is one more round of AI review over every file (process --reinvestigate with the pass number); it reads files that were already reviewed again, and each costs money.",
    finds: &["new pass", "a pass", "the pass", "this pass"],
};

pub const COVERAGE: Term = Term {
    words: "coverage",
    sentence: "the step of deepsec's setup that checks whether the first scan found enough places in the code for the AI to read.",
    finds: &["coverage"],
};

/// Every term, in the order help lists them.
pub const ALL: [&Term; 10] = [
    &REVIEWED,
    &MAY_HAVE_CHANGED,
    &LEFT_OUT,
    &SKIPPED,
    &ENDED_EARLY,
    &KILLED,
    &NOT_KNOWN,
    &UNREPORTED,
    &PASS,
    &COVERAGE,
];

/// The terms of Home's next step and reminders (Home and the hints list).
pub const ADVICE: &[&Term] = &[
    &REVIEWED,
    &MAY_HAVE_CHANGED,
    &LEFT_OUT,
    &SKIPPED,
    &ENDED_EARLY,
    &KILLED,
    &PASS,
    &COVERAGE,
];

/// The heading of the help section.
pub const HEADING: &str = "Words on this screen";

/// The help section of a screen that can show these terms: one line each.
pub fn section(terms: &[&Term]) -> crate::ui::help::Section {
    (
        HEADING.to_string(),
        terms.iter().map(|t| (String::new(), t.line())).collect(),
    )
}

/// The first term `text` shows, for the context line of a selected row.
pub fn first_in(text: &str) -> Option<&'static Term> {
    ALL.iter().copied().find(|t| t.in_text(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The context line explains the word a row shows, and only a word it
    // shows: "pass" the noun, not the verb.
    #[test]
    fn finds_the_word_a_row_shows() {
        assert_eq!(first_in("new pass 3"), Some(&PASS));
        assert_eq!(first_in("pass 2: 10 left"), Some(&PASS));
        assert_eq!(first_in("deepsec-tui does not pass them"), None);
        assert_eq!(first_in("process, Nov 2 10:00, killed"), Some(&KILLED));
        assert_eq!(
            first_in("2 files changed (1 skipped by deepsec's ignore rules)"),
            Some(&SKIPPED)
        );
        assert_eq!(first_in("Cost unreported+"), Some(&UNREPORTED));
    }
}
