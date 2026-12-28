//! The lines `/diff` and `/commit` leave, and the two commands that leave them.
//!
//! The texts are plain functions over what the git layer read, so a test can
//! assert what a review or a diff says without a terminal, and the handlers only
//! decide which text belongs on screen and which review is kept for `/commit
//! --yes`.

use std::path::PathBuf;

use crate::app::{Action, App};
use crate::i18n::{self, Language, NoticeKey};
use crate::theme::Symbols;

use super::{Committed, Diffs, Refusal, Review, Scope, Section, commit, diffs, review, short_id};

/// Most products of a listing drawn before the rest is summarized.
const LIST_ROWS: usize = 24;

/// Localized `branch <name>` or detached HEAD label.
pub(crate) fn branch_label_in(lang: Language, branch: Option<&str>) -> String {
    match branch {
        Some(name) => i18n::notice(lang, NoticeKey::GitBranchLabel).replace("{name}", name),
        None => i18n::notice(lang, NoticeKey::GitDetachedHead).to_string(),
    }
}

/// Localized `/diff` output using the active symbol preset's separator and ellipsis.
pub(crate) fn diff_text_with_symbols(lang: Language, diffs: &Diffs, symbols: Symbols) -> String {
    let sep = symbols.separator;
    let mut lines = vec![format!(
        "diff {sep} {} {sep} {}",
        diffs.root.display(),
        branch_label_in(lang, diffs.branch.as_deref())
    )];
    if let Some(section) = &diffs.staged {
        push_section(
            lang,
            &mut lines,
            i18n::notice(lang, NoticeKey::GitStagedTitle),
            section,
            &symbols,
        );
    }
    if let Some(section) = &diffs.unstaged {
        push_section(
            lang,
            &mut lines,
            i18n::notice(lang, NoticeKey::GitUnstagedTitle),
            section,
            &symbols,
        );
        if !diffs.untracked.is_empty() || diffs.untracked_more {
            let mut row = i18n::notice(lang, NoticeKey::GitUntrackedRow)
                .replace("{n}", &diffs.untracked.len().to_string())
                .replace("{paths}", &diffs.untracked.join(", "));
            if diffs.untracked_more {
                row.push_str(", ");
                row.push_str(symbols.ellipsis);
            }
            lines.push(row);
        }
    }
    lines.join("\n")
}

/// One section of `/diff`: the summary, the paths and the patch.
fn push_section(lang: Language, lines: &mut Vec<String>, name: &str, section: &Section, symbols: &Symbols) {
    lines.push(format!("{name}:"));
    if section.files.is_empty() {
        lines.push(i18n::notice(lang, NoticeKey::GitSectionNothing).to_string());
        lines.push(i18n::notice(lang, NoticeKey::GitSectionDiffNone).replace("{name}", name));
        return;
    }
    lines.push(format!("  {}", section.summary));
    for change in section.files.iter().take(LIST_ROWS) {
        lines.push(format!("  {}", change.line()));
    }
    if section.files.len() > LIST_ROWS {
        let more = i18n::notice(lang, NoticeKey::GitSectionMore)
            .replace("{n}", &(section.files.len() - LIST_ROWS).to_string());
        lines.push(crate::look::adapt_chrome(&more, symbols).into_owned());
    }
    lines.push(i18n::notice(lang, NoticeKey::GitSectionDiffStart).replace("{name}", name));
    if section.patch.is_empty() {
        lines.push(i18n::notice(lang, NoticeKey::GitSectionNoTextDiff).to_string());
    } else {
        for patch_line in section.patch.lines() {
            if symbols.ellipsis.is_ascii() && patch_line == "… diff truncated" {
                lines.push(format!("{} diff truncated", symbols.ellipsis));
            } else {
                lines.push(patch_line.to_string());
            }
        }
    }
    lines.push(i18n::notice(lang, NoticeKey::GitSectionDiffEnd).replace("{name}", name));
    if section.truncated {
        lines.push(i18n::notice(lang, NoticeKey::GitSectionTruncated).to_string());
    }
}

/// Localized `/commit <message>` review output honoring `symbols`.
pub(crate) fn review_text_with_symbols(lang: Language, review: &Review, symbols: &Symbols) -> String {
    let header = i18n::notice(lang, NoticeKey::GitCommitReviewHeader)
        .replace("{id}", &review.id)
        .replace("{tree}", short_id(&review.tree))
        .replace("{root}", &review.root.display().to_string())
        .replace("{branch}", &review.branch);
    let mut lines = vec![crate::look::adapt_chrome(&header, symbols).into_owned()];
    let on_top_of = match review.head.as_deref() {
        Some(head) => i18n::notice(lang, NoticeKey::GitOnTopOf).replace("{head}", short_id(head)),
        None => i18n::notice(lang, NoticeKey::GitFirstCommit).to_string(),
    };
    lines.push(
        i18n::notice(lang, NoticeKey::GitStagedExactFiles)
            .replace("{n}", &review.files.len().to_string())
            .replace("{tail}", &on_top_of),
    );
    for change in &review.files {
        lines.push(format!("  {}", change.line()));
    }
    let newline_mark = if symbols.separator.is_ascii() { " / " } else { " ⏎ " };
    lines.push(
        i18n::notice(lang, NoticeKey::GitMessageLine).replace("{msg}", &review.message.replace('\n', newline_mark)),
    );
    lines.push(i18n::notice(lang, NoticeKey::GitUnstagedLeftAlone).to_string());
    lines.push(i18n::notice(lang, NoticeKey::GitNoHooks).to_string());
    lines.push(i18n::notice(lang, NoticeKey::GitNothingCommittedYet).to_string());
    lines.push(i18n::notice(lang, NoticeKey::GitIndexChangedNote).to_string());
    lines.join("\n")
}

/// Localized finished-commit output.
pub(crate) fn commit_text_in(lang: Language, committed: &Committed) -> String {
    [
        i18n::notice(lang, NoticeKey::GitCommittedLine)
            .replace("{id}", short_id(&committed.id))
            .replace("{branch}", &branch_label_in(lang, committed.branch.as_deref()))
            .replace("{subject}", &committed.subject),
        i18n::notice(lang, NoticeKey::GitCommittedFilesLine).replace("{n}", &committed.files.to_string()),
    ]
    .join("\n")
}

/// The line `/diff <scope>` prints for a scope nothing names.
pub(crate) fn diff_usage_in(lang: Language) -> &'static str {
    i18n::notice(lang, NoticeKey::GitDiffUsage)
}

/// The line `/commit` prints when it has no message or an unknown flag.
pub(crate) fn commit_usage_in(lang: Language) -> &'static str {
    i18n::notice(lang, NoticeKey::GitCommitUsage)
}

impl App {
    /// The directory git should describe, or why there is none.
    ///
    /// A session that runs behind an explicit socket or a remote bridge reports
    /// a directory on the other machine, and one the daemon never named leaves
    /// only the launch directory, which is not known to be the workspace. Both
    /// are refused before git is started, so a local repository that happens to
    /// share a name is never read for a session that does not work there.
    fn git_directory(&self) -> Result<PathBuf, Refusal> {
        if !self.workspace_is_local {
            return Err(Refusal::RemoteSession);
        }
        if !self.workspace_known {
            return Err(Refusal::UnknownWorkspace);
        }
        match self.cwd.as_deref() {
            Some(directory) if !directory.is_empty() => Ok(PathBuf::from(directory)),
            _ => Err(Refusal::UnknownWorkspace),
        }
    }

    /// Answer `/diff`.
    pub(crate) fn run_diff(&mut self, arguments: &str) -> Option<Action> {
        let scope = match arguments.trim() {
            "" | "all" => Scope::Both,
            "staged" | "index" => Scope::Staged,
            "unstaged" | "worktree" => Scope::Unstaged,
            other => {
                self.warn(
                    i18n::notice(self.language, NoticeKey::GitDiffInvalidScope)
                        .replace("{scope}", other)
                        .replace("{usage}", diff_usage_in(self.language)),
                );
                return None;
            }
        };
        let directory = match self.git_directory() {
            Ok(directory) => directory,
            Err(refusal) => {
                self.warn(format!("diff: {}", i18n::format_git_refusal(self.language, &refusal)));
                return None;
            }
        };
        match diffs(&directory, scope) {
            Ok(found) => {
                self.transcript
                    .push_notice(diff_text_with_symbols(self.language, &found, self.symbols));
                // The sections are taller than most panes, so the next frame
                // measures the new block and starts it at the top rather than
                // drawing its end.
                self.scroll.hold_newest();
            }
            Err(refusal) => self.warn(format!("diff: {}", i18n::format_git_refusal(self.language, &refusal))),
        }
        None
    }

    /// Answer `/commit`.
    pub(crate) fn run_commit(&mut self, arguments: &str) -> Option<Action> {
        let trimmed = arguments.trim();
        match trimmed {
            "" => {
                self.warn(format!("commit: {}", commit_usage_in(self.language)));
                return None;
            }
            "--cancel" => {
                if self.commit_review.take().is_some() {
                    self.transcript
                        .push_notice(i18n::notice(self.language, NoticeKey::GitCommitDiscarded));
                } else {
                    self.warn(i18n::notice(self.language, NoticeKey::GitCommitNoReviewToCancel));
                }
                return None;
            }
            "--yes" => {
                let Some(review) = self.commit_review.take() else {
                    self.warn(format!(
                        "commit: {}",
                        i18n::format_git_refusal(self.language, &Refusal::NoReview)
                    ));
                    return None;
                };
                match commit(&review) {
                    Ok(committed) => {
                        self.transcript.push_notice(commit_text_in(self.language, &committed));
                        // The review above may be longer than the pane, so the
                        // line that says what happened is followed to its end.
                        self.scroll.to_bottom();
                        for note in &committed.notes {
                            self.warn(format!("commit: {note}"));
                        }
                    }
                    Err(refusal) => {
                        self.warn(format!("commit: {}", i18n::format_git_refusal(self.language, &refusal)));
                        // A refusal is the answer to the key just pressed; it
                        // is read at the end of the review it names.
                        self.scroll.to_bottom();
                    }
                }
                return None;
            }
            other if other.starts_with("--yes") || other.starts_with("--cancel") => {
                // The two confirmation words take nothing after them; text
                // typed there was meant as a message, and taking it as a flag
                // would confirm a review the user was still describing.
                self.warn(
                    i18n::notice(self.language, NoticeKey::GitCommitFlagsTakeNoText)
                        .replace("{usage}", commit_usage_in(self.language)),
                );
                return None;
            }
            other if other.starts_with("--") => {
                // A flag that is not one of the two above would otherwise
                // become a commit message that looks like an instruction.
                self.warn(
                    i18n::notice(self.language, NoticeKey::GitCommitUnknownFlag)
                        .replace("{flag}", other)
                        .replace("{usage}", commit_usage_in(self.language)),
                );
                return None;
            }
            _ => {}
        }
        if self.commit_review.is_some() {
            self.warn(format!(
                "commit: {}",
                i18n::format_git_refusal(self.language, &Refusal::ReviewOpen)
            ));
            return None;
        }
        let directory = match self.git_directory() {
            Ok(directory) => directory,
            Err(refusal) => {
                self.warn(format!("commit: {}", i18n::format_git_refusal(self.language, &refusal)));
                return None;
            }
        };
        match review(&directory, trimmed) {
            Ok(review) => {
                self.transcript
                    .push_notice(review_text_with_symbols(self.language, &review, &self.symbols));
                self.scroll.hold_newest();
                self.commit_review = Some(review);
            }
            Err(refusal) => self.warn(format!("commit: {}", i18n::format_git_refusal(self.language, &refusal))),
        }
        None
    }
}
